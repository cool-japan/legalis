//! Response compression middleware: negotiation, exclusions and streaming,
//! through a minimal axum router and through the real API router.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::routing::get;
use futures::StreamExt;
use legalis_api::compression::{CompressionConfig, ResponseCompressionLayer};
use tokio::sync::{Mutex, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tower::ServiceExt;

/// Deadline for every single wait in these tests.
const DEADLINE: Duration = Duration::from_secs(10);

/// A compressible JSON-ish body of about `len` bytes.
fn compressible(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 64);
    let mut i: u64 = 0;
    while out.len() < len {
        out.extend_from_slice(
            format!(
                "{{\"id\":{i},\"title\":\"statute {}\",\"ok\":true}}\n",
                i % 97
            )
            .as_bytes(),
        );
        i += 1;
    }
    out.truncate(len);
    out
}

type Rx = Arc<Mutex<Option<mpsc::Receiver<Bytes>>>>;

fn fixed(content_type: &'static str, body: Vec<u8>) -> Response<Body> {
    Response::builder()
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap_or_default()
}

/// A minimal router using the same middleware as the API.
fn test_router(config: CompressionConfig, stream_rx: Rx, sse_rx: Rx) -> Router {
    Router::new()
        .route(
            "/big",
            get(|| async { fixed("application/json", compressible(8192)) }),
        )
        .route(
            "/small",
            get(|| async { fixed("text/plain", b"ok".to_vec()) }),
        )
        .route(
            "/png",
            get(|| async { fixed("image/png", compressible(8192)) }),
        )
        .route(
            "/zip",
            get(|| async { fixed("application/zip", compressible(8192)) }),
        )
        .route(
            "/encoded",
            get(|| async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::CONTENT_ENCODING, "br")
                    .body(Body::from(compressible(8192)))
                    .unwrap_or_default()
            }),
        )
        .route(
            "/etag",
            get(|| async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "text/plain")
                    .header(header::ETAG, "\"v1\"")
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::VARY, "Origin")
                    .body(Body::from(compressible(8192)))
                    .unwrap_or_default()
            }),
        )
        .route(
            "/vary-already",
            get(|| async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "text/plain")
                    .header(header::VARY, "accept-encoding")
                    .body(Body::from(compressible(8192)))
                    .unwrap_or_default()
            }),
        )
        .route(
            "/no-content",
            get(|| async {
                Response::builder()
                    .status(StatusCode::NO_CONTENT)
                    .body(Body::empty())
                    .unwrap_or_default()
            }),
        )
        .route(
            "/stream",
            get(move || {
                let rx = Arc::clone(&stream_rx);
                async move {
                    let Some(rx) = rx.lock().await.take() else {
                        return Response::builder()
                            .status(StatusCode::GONE)
                            .body(Body::empty())
                            .unwrap_or_default();
                    };
                    let stream = ReceiverStream::new(rx).map(Ok::<_, std::io::Error>);
                    Response::builder()
                        .header(header::CONTENT_TYPE, "application/x-ndjson")
                        .body(Body::from_stream(stream))
                        .unwrap_or_default()
                }
            }),
        )
        .route(
            "/sse",
            get(move || {
                let rx = Arc::clone(&sse_rx);
                async move {
                    let rx = rx.lock().await.take();
                    let stream = futures::stream::iter(rx).flat_map(ReceiverStream::new).map(
                        |data: Bytes| {
                            Ok::<_, std::convert::Infallible>(
                                Event::default().data(String::from_utf8_lossy(&data)),
                            )
                        },
                    );
                    Sse::new(stream)
                }
            }),
        )
        .layer(ResponseCompressionLayer::new(config))
}

fn simple_router(config: CompressionConfig) -> Router {
    test_router(
        config,
        Arc::new(Mutex::new(None)),
        Arc::new(Mutex::new(None)),
    )
}

async fn request(
    app: Router,
    method: Method,
    uri: &str,
    accept_encoding: Option<&str>,
) -> Response<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(ae) = accept_encoding {
        builder = builder.header(header::ACCEPT_ENCODING, ae);
    }
    let req = builder.body(Body::empty()).unwrap_or_default();
    match tokio::time::timeout(DEADLINE, app.oneshot(req)).await {
        Ok(Ok(res)) => res,
        Ok(Err(never)) => match never {},
        Err(_) => panic!("request to {uri} timed out"),
    }
}

async fn body_bytes(res: Response<Body>) -> Vec<u8> {
    match tokio::time::timeout(DEADLINE, axum::body::to_bytes(res.into_body(), usize::MAX)).await {
        Ok(Ok(bytes)) => bytes.to_vec(),
        Ok(Err(e)) => panic!("body error: {e}"),
        Err(_) => panic!("body timed out"),
    }
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn vary_tokens(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

fn has_vary_accept_encoding(headers: &HeaderMap) -> bool {
    vary_tokens(headers).iter().any(|t| t == "accept-encoding")
}

fn gunzip(data: &[u8]) -> Vec<u8> {
    match oxiarc_deflate::gzip_decompress(data) {
        Ok(out) => out,
        Err(e) => panic!("gzip decode failed: {e}"),
    }
}

fn unzlib(data: &[u8]) -> Vec<u8> {
    match oxiarc_deflate::zlib_decompress(data) {
        Ok(out) => out,
        Err(e) => panic!("zlib decode failed: {e}"),
    }
}

/// Send the request and return (encoding, decoded body, headers).
async fn fetch_decoded(
    app: Router,
    uri: &str,
    accept_encoding: Option<&str>,
) -> (Option<String>, Vec<u8>, HeaderMap) {
    let res = request(app, Method::GET, uri, accept_encoding).await;
    let headers = res.headers().clone();
    let encoding = header_str(&headers, header::CONTENT_ENCODING).map(str::to_string);
    let raw = body_bytes(res).await;
    let decoded = match encoding.as_deref() {
        Some("gzip") => gunzip(&raw),
        Some("deflate") => unzlib(&raw),
        _ => raw,
    };
    (encoding, decoded, headers)
}

#[tokio::test]
async fn gzip_round_trips() {
    let res = request(
        simple_router(CompressionConfig::default()),
        Method::GET,
        "/big",
        Some("gzip"),
    )
    .await;
    let headers = res.headers().clone();
    assert_eq!(header_str(&headers, header::CONTENT_ENCODING), Some("gzip"));
    assert!(headers.get(header::CONTENT_LENGTH).is_none());
    assert!(has_vary_accept_encoding(&headers));
    let raw = body_bytes(res).await;
    assert!(
        raw.len() < 8192 / 2,
        "gzip output not smaller: {}",
        raw.len()
    );
    assert_eq!(gunzip(&raw), compressible(8192));
}

#[tokio::test]
async fn deflate_round_trips() {
    let (encoding, body, headers) = fetch_decoded(
        simple_router(CompressionConfig::default()),
        "/big",
        Some("deflate"),
    )
    .await;
    assert_eq!(encoding.as_deref(), Some("deflate"));
    assert!(has_vary_accept_encoding(&headers));
    assert_eq!(body, compressible(8192));
}

#[tokio::test]
async fn negotiation_follows_rfc_9110() {
    let cases: &[(&str, Option<&str>)] = &[
        ("gzip, deflate", Some("gzip")),
        ("deflate, gzip", Some("gzip")),
        ("gzip;q=0.5, deflate;q=0.9", Some("deflate")),
        ("GZIP;Q=1.0", Some("gzip")),
        ("gzip;q=0, deflate", Some("deflate")),
        ("gzip;q=0, deflate;q=0", None),
        ("*", Some("gzip")),
        ("*;q=0.5, gzip;q=0", Some("deflate")),
        ("*;q=0", None),
        ("identity", None),
        ("identity;q=1, gzip;q=0.5", None),
        ("", None),
        ("br", None),
        ("br, zstd;q=0.9", None),
        // Identity refused and no offered coding named: the server's own
        // preference applies (RFC 9110 §12.5.3, as oxiarc-http reads it).
        ("br, identity;q=0", Some("gzip")),
        ("gzip;q=0, identity;q=0", Some("deflate")),
        // Identity and every offered coding refused: sent as identity anyway.
        ("gzip;q=0, deflate;q=0, identity;q=0", None),
        ("*;q=0, identity;q=0", None),
    ];
    for (accept, expected) in cases {
        let (encoding, body, headers) = fetch_decoded(
            simple_router(CompressionConfig::default()),
            "/big",
            Some(accept),
        )
        .await;
        assert_eq!(
            encoding.as_deref(),
            *expected,
            "Accept-Encoding: {accept:?}"
        );
        assert_eq!(body, compressible(8192), "Accept-Encoding: {accept:?}");
        assert!(
            has_vary_accept_encoding(&headers),
            "Vary missing for {accept:?}"
        );
        if expected.is_none() {
            assert_eq!(
                header_str(&headers, header::CONTENT_LENGTH),
                Some("8192"),
                "identity response lost its Content-Length for {accept:?}"
            );
        }
    }
}

#[tokio::test]
async fn no_accept_encoding_means_identity() {
    let (encoding, body, headers) =
        fetch_decoded(simple_router(CompressionConfig::default()), "/big", None).await;
    assert_eq!(encoding, None);
    assert_eq!(body, compressible(8192));
    assert!(has_vary_accept_encoding(&headers));
    assert_eq!(header_str(&headers, header::CONTENT_LENGTH), Some("8192"));
}

#[tokio::test]
async fn small_body_is_untouched() {
    let (encoding, body, headers) = fetch_decoded(
        simple_router(CompressionConfig::default()),
        "/small",
        Some("gzip"),
    )
    .await;
    assert_eq!(encoding, None);
    assert_eq!(body, b"ok");
    assert!(has_vary_accept_encoding(&headers));
}

#[tokio::test]
async fn threshold_is_configurable() {
    let config = CompressionConfig::new().with_min_size(0).with_level(1);
    let (encoding, body, _) = fetch_decoded(simple_router(config), "/small", Some("gzip")).await;
    assert_eq!(encoding.as_deref(), Some("gzip"));
    assert_eq!(body, b"ok");

    let config = CompressionConfig::new().with_min_size(10_000);
    let (encoding, _, _) = fetch_decoded(simple_router(config), "/big", Some("gzip")).await;
    assert_eq!(encoding, None);
}

#[tokio::test]
async fn every_level_produces_valid_gzip() {
    for level in 0..=9 {
        let config = CompressionConfig::new().with_level(level);
        let (encoding, body, _) = fetch_decoded(simple_router(config), "/big", Some("gzip")).await;
        assert_eq!(encoding.as_deref(), Some("gzip"), "level {level}");
        assert_eq!(body, compressible(8192), "level {level}");
    }
}

#[tokio::test]
async fn disabled_config_passes_through() {
    let res = request(
        simple_router(CompressionConfig::disabled()),
        Method::GET,
        "/big",
        Some("gzip"),
    )
    .await;
    assert!(res.headers().get(header::CONTENT_ENCODING).is_none());
    assert!(!has_vary_accept_encoding(res.headers()));
    assert_eq!(body_bytes(res).await, compressible(8192));
}

#[tokio::test]
async fn incompressible_media_types_are_untouched() {
    for uri in ["/png", "/zip"] {
        let res = request(
            simple_router(CompressionConfig::default()),
            Method::GET,
            uri,
            Some("gzip, deflate"),
        )
        .await;
        assert!(
            res.headers().get(header::CONTENT_ENCODING).is_none(),
            "{uri}"
        );
        assert!(!has_vary_accept_encoding(res.headers()), "{uri}");
        assert_eq!(
            header_str(res.headers(), header::CONTENT_LENGTH),
            Some("8192"),
            "{uri}"
        );
        assert_eq!(body_bytes(res).await, compressible(8192), "{uri}");
    }
}

#[tokio::test]
async fn already_encoded_is_untouched() {
    let res = request(
        simple_router(CompressionConfig::default()),
        Method::GET,
        "/encoded",
        Some("gzip"),
    )
    .await;
    assert_eq!(
        header_str(res.headers(), header::CONTENT_ENCODING),
        Some("br")
    );
    assert!(!has_vary_accept_encoding(res.headers()));
    assert_eq!(body_bytes(res).await, compressible(8192));
}

#[tokio::test]
async fn head_announces_the_get_encoding_without_a_body() {
    let res = request(
        simple_router(CompressionConfig::default()),
        Method::HEAD,
        "/big",
        Some("gzip"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        header_str(res.headers(), header::CONTENT_ENCODING),
        Some("gzip")
    );
    assert!(res.headers().get(header::CONTENT_LENGTH).is_none());
    assert!(has_vary_accept_encoding(res.headers()));
    assert!(body_bytes(res).await.is_empty());
}

#[tokio::test]
async fn no_content_is_untouched() {
    let res = request(
        simple_router(CompressionConfig::default()),
        Method::GET,
        "/no-content",
        Some("gzip"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert!(res.headers().get(header::CONTENT_ENCODING).is_none());
    assert!(!has_vary_accept_encoding(res.headers()));
}

#[tokio::test]
async fn compressed_response_fixes_validators_and_vary() {
    let res = request(
        simple_router(CompressionConfig::default()),
        Method::GET,
        "/etag",
        Some("gzip"),
    )
    .await;
    let headers = res.headers().clone();
    assert_eq!(header_str(&headers, header::CONTENT_ENCODING), Some("gzip"));
    assert_eq!(header_str(&headers, header::ETAG), Some("W/\"v1\""));
    assert!(headers.get(header::ACCEPT_RANGES).is_none());
    let tokens = vary_tokens(&headers);
    assert!(tokens.contains(&"origin".to_string()), "{tokens:?}");
    assert_eq!(
        tokens.iter().filter(|t| *t == "accept-encoding").count(),
        1,
        "{tokens:?}"
    );

    let res = request(
        simple_router(CompressionConfig::default()),
        Method::GET,
        "/vary-already",
        Some("gzip"),
    )
    .await;
    let tokens = vary_tokens(res.headers());
    assert_eq!(tokens, vec!["accept-encoding".to_string()]);
}

/// Read the next data frame, failing the test if none arrives in time.
async fn next_frame(stream: &mut axum::body::BodyDataStream, what: &str) -> Option<Bytes> {
    match tokio::time::timeout(DEADLINE, stream.next()).await {
        Ok(Some(Ok(bytes))) => Some(bytes),
        Ok(Some(Err(e))) => panic!("{what}: body error {e}"),
        Ok(None) => None,
        Err(_) => panic!("{what}: no frame within the deadline (body buffered?)"),
    }
}

#[tokio::test]
async fn streamed_multi_megabyte_body_is_compressed_incrementally() {
    const CHUNK: usize = 64 * 1024;
    const CHUNKS: usize = 64; // 4 MiB
    let (tx, rx) = mpsc::channel::<Bytes>(1);
    let app = test_router(
        CompressionConfig::default(),
        Arc::new(Mutex::new(Some(rx))),
        Arc::new(Mutex::new(None)),
    );
    let res = request(app, Method::GET, "/stream", Some("gzip")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        header_str(res.headers(), header::CONTENT_ENCODING),
        Some("gzip")
    );
    assert!(has_vary_accept_encoding(res.headers()));
    let mut stream = res.into_body().into_data_stream();

    let original = compressible(CHUNK * CHUNKS);
    let mut compressed = Vec::new();
    for (index, chunk) in original.chunks(CHUNK).enumerate() {
        let sent = tokio::time::timeout(DEADLINE, tx.send(Bytes::copy_from_slice(chunk))).await;
        assert!(
            matches!(sent, Ok(Ok(()))),
            "chunk {index} could not be sent"
        );
        // The compressed form of this chunk must arrive before the next one
        // is produced: the middleware may not wait for the whole body.
        let frame = next_frame(&mut stream, &format!("chunk {index}")).await;
        let Some(frame) = frame else {
            panic!("stream ended after chunk {index}");
        };
        assert!(!frame.is_empty());
        compressed.extend_from_slice(&frame);
    }
    drop(tx);
    while let Some(frame) = next_frame(&mut stream, "trailer").await {
        compressed.extend_from_slice(&frame);
    }
    assert!(
        compressed.len() < original.len() / 4,
        "streamed body not compressed: {} -> {}",
        original.len(),
        compressed.len()
    );
    assert_eq!(gunzip(&compressed), original);
}

#[tokio::test]
async fn sse_is_untouched_and_incremental() {
    let (tx, rx) = mpsc::channel::<Bytes>(1);
    let app = test_router(
        CompressionConfig::new().with_min_size(0),
        Arc::new(Mutex::new(None)),
        Arc::new(Mutex::new(Some(rx))),
    );
    let res = request(app, Method::GET, "/sse", Some("gzip, deflate")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        header_str(res.headers(), header::CONTENT_TYPE)
            .is_some_and(|ct| ct.starts_with("text/event-stream"))
    );
    assert!(res.headers().get(header::CONTENT_ENCODING).is_none());
    assert!(!has_vary_accept_encoding(res.headers()));
    let mut stream = res.into_body().into_data_stream();
    for word in ["first", "second", "third"] {
        let sent = tokio::time::timeout(DEADLINE, tx.send(Bytes::from(word))).await;
        assert!(matches!(sent, Ok(Ok(()))));
        let frame = next_frame(&mut stream, word).await;
        let text = frame.map(|f| String::from_utf8_lossy(&f).into_owned());
        assert_eq!(text, Some(format!("data: {word}\n\n")));
    }
}

#[tokio::test]
async fn real_router_compresses_openapi_spec() {
    let state = Arc::new(legalis_api::AppState::new());
    let app = legalis_api::create_router(Arc::clone(&state));
    let (identity_encoding, identity_body, _) =
        fetch_decoded(app.clone(), "/api-docs/openapi.json", None).await;
    assert_eq!(identity_encoding, None);
    assert!(identity_body.len() > 1024);

    for accept in ["gzip", "deflate"] {
        let (encoding, body, headers) =
            fetch_decoded(app.clone(), "/api-docs/openapi.json", Some(accept)).await;
        assert_eq!(encoding.as_deref(), Some(accept));
        assert!(has_vary_accept_encoding(&headers));
        assert_eq!(body, identity_body, "{accept} body differs");
        let parsed: Result<serde_json::Value, _> = serde_json::from_slice(&body);
        assert!(parsed.is_ok());
    }
}

#[tokio::test]
async fn real_router_uses_configured_threshold() {
    let state = Arc::new(legalis_api::AppState::new());
    let app = legalis_api::create_router_with_compression(
        state,
        CompressionConfig::new().with_min_size(u64::MAX),
    );
    let (encoding, _, headers) = fetch_decoded(app, "/api-docs/openapi.json", Some("gzip")).await;
    assert_eq!(encoding, None);
    assert!(has_vary_accept_encoding(&headers));
}

#[cfg(feature = "graphql")]
#[tokio::test]
async fn real_router_serves_graphql_with_feature() {
    let app = legalis_api::create_router(Arc::new(legalis_api::AppState::new()));
    let res = request(app, Method::GET, "/graphql/playground", None).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[cfg(not(feature = "graphql"))]
#[tokio::test]
async fn real_router_has_no_graphql_without_feature() {
    let app = legalis_api::create_router(Arc::new(legalis_api::AppState::new()));
    let res = request(app.clone(), Method::GET, "/graphql/playground", None).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}
