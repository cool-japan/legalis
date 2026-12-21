//! Response compression middleware (gzip / deflate), built on the Pure Rust
//! [`oxiarc_http`] codecs.
//!
//! [`ResponseCompressionLayer`] replaces `tower_http::compression`, whose
//! codecs come from `flate2`. [`create_router`](crate::create_router) installs
//! it with [`CompressionConfig::default`];
//! [`create_router_with_compression`](crate::create_router_with_compression)
//! takes explicit settings, and the server binary reads them from the
//! environment with [`CompressionConfig::from_env`].
//!
//! # Negotiation
//!
//! The coding is chosen with [`oxiarc_http::negotiate`], which implements
//! RFC 9110 §12.5.3: q-values, `q=0` exclusions, `identity` and the `*`
//! wildcard. The server offers `gzip` first, then `deflate`; the client's
//! q-values decide, and the server's order only breaks ties.
//!
//! - No `Accept-Encoding` header: the response is sent uncompressed.
//! - An empty header, `identity`, or codings this server does not produce
//!   (for example only `br`): sent uncompressed.
//! - The client refuses identity but names none of the codings offered here
//!   (for example `br, identity;q=0`): the server's first choice, gzip.
//! - The client refuses identity *and* every coding offered here (for
//!   example `gzip;q=0, deflate;q=0, identity;q=0`): sent uncompressed
//!   anyway, as RFC 9110 §12.5.3 allows ("disregard the header"), rather
//!   than turning a successful answer into an error.
//!
//! # What is never compressed
//!
//! These responses pass through byte-for-byte, with no `Vary` added:
//!
//! - responses that already carry `Content-Encoding`;
//! - `text/event-stream` (Server-Sent Events) and `application/grpc*`;
//! - informational responses, including `101 Switching Protocols`
//!   (WebSocket upgrades), `204 No Content` and `206 Partial Content`
//!   (and anything else with a `Content-Range`);
//! - media types that are already compressed or binary: `image/*` (except
//!   `image/svg+xml`), `audio/*`, `video/*`, `font/woff`, `font/woff2`,
//!   archives (`application/zip`, `gzip`, `zstd`, `x-xz`, `x-bzip2`,
//!   `x-7z-compressed`, rar, ...), `*+zip` types and the OOXML / OpenDocument
//!   office formats, `application/pdf` and `application/octet-stream`;
//! - responses whose `Cache-Control` has `no-transform`.
//!
//! Every other response gets `Vary: Accept-Encoding` (appended, never
//! duplicated), whether or not this particular one ends up compressed. It is
//! then still sent uncompressed when it answers a `HEAD` request, is a
//! `304 Not Modified`, or has a body whose exact size is known and smaller
//! than [`CompressionConfig::min_size`] (or is empty).
//!
//! # What changes on a compressed response
//!
//! `Content-Encoding` is set, `Content-Length` and `Accept-Ranges` are
//! removed (the compressed size is not known in advance and byte ranges of
//! the encoded form are not served), and a strong `ETag` is made weak,
//! because the encoded bytes differ from the identity bytes it named.
//!
//! # Streaming
//!
//! Bodies are compressed frame by frame, never buffered whole: every data
//! frame the handler produces is written to a streaming
//! [`oxiarc_http::Encoder`] and flushed with a DEFLATE sync flush, and the
//! bytes that produces are sent on at once as one frame. Streamed responses
//! (NDJSON, JSON arrays, ...) therefore stay incremental, and memory use is
//! bounded by the largest single frame, not by the body. The stream stays
//! one gzip member / one zlib stream, so ordinary one-shot decoders read it.
//! Trailers of the inner body are not forwarded (no route of this API sends
//! any).

mod body;
mod config;
mod layer;
mod policy;

pub use config::{
    CompressionConfig, CompressionConfigError, ENV_ENABLED, ENV_LEVEL, ENV_MIN_SIZE, MAX_LEVEL,
};
pub use layer::{ResponseCompression, ResponseCompressionLayer};
