//! Mock object stores that verify every request's authentication:
//! [`MockS3`] (SigV4), [`MockAzureBlob`] (Shared Key) and [`MockGcs`]
//! (OAuth 2.0 service-account tokens).
//!
//! [`MockS3`] is a path-style S3 endpoint. It keeps objects in memory and implements the operations the
//! S3 backend of [`crate::blob`] uses: `PUT` (with `If-None-Match: *`),
//! `GET` (with `Range`), `HEAD`, `DELETE`, ListObjectsV2 with paging, and
//! multipart uploads (parts of at least 5 MiB except the last). Each
//! request's `Authorization` header is checked by recomputing the
//! signature with [`crate::sigv4`] over exactly the headers the request
//! lists as signed, and the `X-Amz-Content-Sha256` value against the body;
//! a mismatch is `403 SignatureDoesNotMatch`.
//!
//! ```
//! # fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::test_util::blob::MockS3;
//!
//! let s3 = MockS3::start("eu-west-1", "evidence", "AKID", "secret")?;
//! assert!(s3.endpoint().starts_with("http://127.0.0.1:"));
//! assert_eq!(s3.object("missing"), None);
//! # Ok(())
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod azure;
mod gcs;

pub use azure::{AzureFault, MockAzureBlob};
pub use gcs::{GcsFault, MockGcs};

use super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use crate::error::NetError;
use crate::http::{Headers, HttpClientOptions, Method};
use crate::sigv4::{Credentials, SigV4Signer};

/// Smallest multipart part except the last (S3's limit).
pub const MIN_PART_BYTES: usize = 5 * 1024 * 1024;
/// Largest accepted clock difference of a signed request.
pub const MAX_SKEW: Duration = Duration::from_secs(15 * 60);

/// A failure the mock produces (after checking the signature) until
/// cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum S3Fault {
    /// Answer every request with this status and an `InternalError`
    /// document.
    Status(u16),
    /// Answer listings with a truncated page that has no continuation
    /// token.
    MalformedList,
    /// Answer `HEAD` without `Content-Length`.
    MissingContentLength,
    /// Answer correctly after this delay.
    Delay(Duration),
}

#[derive(Debug, Default)]
struct S3State {
    objects: BTreeMap<String, Vec<u8>>,
    uploads: BTreeMap<String, (String, BTreeMap<u32, Vec<u8>>)>,
    completed_uploads: usize,
    verified: usize,
    page_size: usize,
    next_upload: u64,
    fault: Option<S3Fault>,
}

struct Identity {
    region: String,
    bucket: String,
    access_key: String,
    secret: String,
}

fn lock(state: &Mutex<S3State>) -> MutexGuard<'_, S3State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A mock S3 endpoint on `http://127.0.0.1:<port>`.
pub struct MockS3 {
    server: MockHttpServer,
    state: Arc<Mutex<S3State>>,
}

impl fmt::Debug for MockS3 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockS3")
            .field("endpoint", &self.endpoint())
            .finish_non_exhaustive()
    }
}

impl MockS3 {
    /// Start a store with one bucket that accepts requests signed with
    /// these credentials for `region`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the server cannot bind.
    pub fn start(
        region: &str,
        bucket: &str,
        access_key: &str,
        secret: &str,
    ) -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(S3State {
            page_size: 1000,
            ..S3State::default()
        }));
        let identity = Arc::new(Identity {
            region: region.to_string(),
            bucket: bucket.to_string(),
            access_key: access_key.to_string(),
            secret: secret.to_string(),
        });
        for method in ["GET", "PUT", "POST", "DELETE", "HEAD"] {
            let shared = Arc::clone(&state);
            let identity = Arc::clone(&identity);
            server
                .on_prefix(method, "/")
                .respond_with(move |request| handle(&shared, &identity, request));
        }
        Ok(Self { server, state })
    }

    /// The endpoint URL (use path-style addressing).
    pub fn endpoint(&self) -> String {
        self.server.base_url()
    }

    /// Client options for this server (proxies off).
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Keys per ListObjectsV2 page (default 1000).
    pub fn set_page_size(&self, size: usize) {
        lock(&self.state).page_size = size.max(1);
    }

    /// Fail as described until [`Self::clear_fault`].
    pub fn set_fault(&self, fault: S3Fault) {
        lock(&self.state).fault = Some(fault);
    }

    /// Answer normally again.
    pub fn clear_fault(&self) {
        lock(&self.state).fault = None;
    }

    /// The stored bytes of `key`.
    pub fn object(&self, key: &str) -> Option<Vec<u8>> {
        lock(&self.state).objects.get(key).cloned()
    }

    /// How many requests had a valid signature.
    pub fn verified_signatures(&self) -> usize {
        lock(&self.state).verified
    }

    /// How many multipart uploads completed.
    pub fn completed_multipart_uploads(&self) -> usize {
        lock(&self.state).completed_uploads
    }

    /// Every request received.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(legalis_crypto::hash::sha256(bytes).as_bytes())
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn s3_error(status: u16, code: &str, message: &str) -> MockResponse {
    MockResponse::new(status)
        .header("content-type", "application/xml")
        .body(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>{code}</Code><Message>{}</Message></Error>",
            xml_escape(message)
        ))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_map(query: Option<&str>) -> BTreeMap<String, String> {
    query
        .unwrap_or_default()
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(pair), String::new()),
        })
        .collect()
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYYMMDDTHHMMSSZ`.
fn parse_amz_date(text: &str) -> Option<SystemTime> {
    let bytes = text.as_bytes();
    if bytes.len() != 16 || bytes[8] != b'T' || bytes[15] != b'Z' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let days = days_from_civil(number(0..4)?, number(4..6)?, number(6..8)?);
    let seconds = days * 86_400 + number(9..11)? * 3600 + number(11..13)? * 60 + number(13..15)?;
    Some(UNIX_EPOCH + Duration::from_secs(u64::try_from(seconds).ok()?))
}

/// Recompute the signature of `request`.
fn verify(identity: &Identity, request: &RecordedRequest) -> Result<(), MockResponse> {
    let denied = |message: &str| s3_error(403, "SignatureDoesNotMatch", message);
    let authorization = request
        .header("authorization")
        .ok_or_else(|| s3_error(403, "AccessDenied", "anonymous access is not allowed"))?;
    let rest = authorization
        .strip_prefix("AWS4-HMAC-SHA256 ")
        .ok_or_else(|| denied("unsupported algorithm"))?;
    let mut credential = None;
    let mut signed_headers = None;
    let mut signature = None;
    for part in rest.split(',') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("Credential=") {
            credential = Some(v);
        } else if let Some(v) = part.strip_prefix("SignedHeaders=") {
            signed_headers = Some(v);
        } else if let Some(v) = part.strip_prefix("Signature=") {
            signature = Some(v);
        }
    }
    let (credential, signed_headers, signature) = match (credential, signed_headers, signature) {
        (Some(c), Some(h), Some(s)) => (c, h, s),
        _ => return Err(denied("malformed Authorization header")),
    };
    let scope: Vec<&str> = credential.split('/').collect();
    if scope.first() != Some(&identity.access_key.as_str()) {
        return Err(s3_error(403, "InvalidAccessKeyId", "unknown access key"));
    }
    if scope.get(2) != Some(&identity.region.as_str()) || scope.get(3) != Some(&"s3") {
        return Err(denied("wrong credential scope"));
    }
    let stamp = request
        .header("x-amz-date")
        .ok_or_else(|| denied("x-amz-date missing"))?;
    let time = parse_amz_date(stamp).ok_or_else(|| denied("bad x-amz-date"))?;
    let skew = match SystemTime::now().duration_since(time) {
        Ok(behind) => behind,
        Err(ahead) => ahead.duration(),
    };
    if skew > MAX_SKEW {
        return Err(s3_error(
            403,
            "RequestTimeTooSkewed",
            "clock skew too large",
        ));
    }
    let body_hash = sha256_hex(request.body());
    if request.header("x-amz-content-sha256") != Some(body_hash.as_str()) {
        return Err(s3_error(
            400,
            "XAmzContentSHA256Mismatch",
            "the body does not match x-amz-content-sha256",
        ));
    }
    let mut headers = Headers::new();
    for name in signed_headers.split(';') {
        let value = request
            .header(name)
            .ok_or_else(|| denied("a signed header is missing"))?;
        headers
            .insert(name, value)
            .map_err(|_| denied("bad signed header"))?;
    }
    let host = request.header("host").ok_or_else(|| denied("no host"))?;
    let mut url = format!("http://{host}{}", request.path());
    if let Some(query) = request.query() {
        url.push('?');
        url.push_str(query);
    }
    let method = match request.method() {
        "GET" => Method::Get,
        "PUT" => Method::Put,
        "POST" => Method::Post,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        _ => return Err(denied("unsupported method")),
    };
    let signer = SigV4Signer::s3(
        Credentials::new(&identity.access_key, &identity.secret),
        &identity.region,
    )
    .map_err(|_| denied("signer"))?;
    let details = signer
        .sign_headers(method, &url, &mut headers, request.body(), time)
        .map_err(|_| denied("cannot recompute the signature"))?;
    let same = details.signed_headers() == signed_headers
        && details.signature().len() == signature.len()
        && details
            .signature()
            .bytes()
            .zip(signature.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    if same {
        Ok(())
    } else {
        Err(denied(
            "The request signature we calculated does not match the signature you provided.",
        ))
    }
}

/// `(PartNumber, ETag)` of every `<Part>` of a CompleteMultipartUpload
/// document, in document order.
fn listed_parts(xml: &str) -> Vec<(u32, String)> {
    let inner = |text: &str, tag: &str| -> Option<String> {
        let open = format!("<{tag}>");
        let start = text.find(&open)? + open.len();
        let end = text[start..].find(&format!("</{tag}>"))? + start;
        Some(
            text[start..end]
                .replace("&quot;", "\"")
                .replace("&amp;", "&"),
        )
    };
    xml.split("<Part>")
        .skip(1)
        .filter_map(|part| {
            let number = inner(part, "PartNumber")?.trim().parse().ok()?;
            Some((number, inner(part, "ETag")?))
        })
        .collect()
}

fn etag(body: &[u8]) -> String {
    format!("\"{}\"", &sha256_hex(body)[..32])
}

fn handle(state: &Mutex<S3State>, identity: &Identity, request: &RecordedRequest) -> MockResponse {
    if let Err(response) = verify(identity, request) {
        return response;
    }
    let mut state = lock(state);
    state.verified += 1;
    let delay = match state.fault {
        Some(S3Fault::Status(status)) => {
            return s3_error(status, "InternalError", "injected failure");
        }
        Some(S3Fault::Delay(delay)) => delay,
        _ => Duration::ZERO,
    };
    let path = request.path().trim_start_matches('/');
    let (bucket, key) = match path.split_once('/') {
        Some((bucket, key)) => (bucket, percent_decode(key)),
        None => (path, String::new()),
    };
    if bucket != identity.bucket {
        return s3_error(404, "NoSuchBucket", "The specified bucket does not exist");
    }
    let query = query_map(request.query());
    let response = if key.is_empty() {
        match request.method() {
            "GET" if query.get("list-type").map(String::as_str) == Some("2") => {
                list(&state, &query)
            }
            _ => s3_error(405, "MethodNotAllowed", "bucket operation not supported"),
        }
    } else {
        object(&mut state, request, &key, &query)
    };
    response.delay(delay)
}

fn list(state: &S3State, query: &BTreeMap<String, String>) -> MockResponse {
    if state.fault == Some(S3Fault::MalformedList) {
        return MockResponse::new(200)
            .header("content-type", "application/xml")
            .body("<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>");
    }
    let prefix = query.get("prefix").cloned().unwrap_or_default();
    let start: usize = match query.get("continuation-token") {
        Some(token) => match token.strip_prefix("pos-").and_then(|n| n.parse().ok()) {
            Some(start) => start,
            None => return s3_error(400, "InvalidArgument", "bad continuation token"),
        },
        None => 0,
    };
    let matching: Vec<(&String, &Vec<u8>)> = state
        .objects
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .collect();
    let page: Vec<_> = matching.iter().skip(start).take(state.page_size).collect();
    let next = start + page.len();
    let truncated = next < matching.len();
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult><Name>b</Name><Prefix>{}</Prefix><KeyCount>{}</KeyCount><MaxKeys>{}</MaxKeys><IsTruncated>{truncated}</IsTruncated>",
        xml_escape(&prefix),
        page.len(),
        state.page_size
    );
    for (key, body) in page {
        xml.push_str(&format!(
            "<Contents><Key>{}</Key><Size>{}</Size><ETag>{}</ETag></Contents>",
            xml_escape(key),
            body.len(),
            xml_escape(&etag(body))
        ));
    }
    if truncated {
        xml.push_str(&format!(
            "<NextContinuationToken>pos-{next}</NextContinuationToken>"
        ));
    }
    xml.push_str("</ListBucketResult>");
    MockResponse::new(200)
        .header("content-type", "application/xml")
        .body(xml)
}

fn object(
    state: &mut S3State,
    request: &RecordedRequest,
    key: &str,
    query: &BTreeMap<String, String>,
) -> MockResponse {
    let no_such_key = || s3_error(404, "NoSuchKey", "The specified key does not exist.");
    match (request.method(), query.get("uploadId")) {
        ("PUT", Some(upload_id)) => {
            let Some(number) = query.get("partNumber").and_then(|n| n.parse::<u32>().ok()) else {
                return s3_error(400, "InvalidArgument", "partNumber missing");
            };
            match state.uploads.get_mut(upload_id) {
                Some((upload_key, parts)) if upload_key == key => {
                    parts.insert(number, request.body().to_vec());
                    MockResponse::new(200).header("etag", &etag(request.body()))
                }
                _ => s3_error(404, "NoSuchUpload", "unknown upload"),
            }
        }
        ("POST", Some(upload_id)) => {
            let Some((upload_key, parts)) = state.uploads.remove(upload_id) else {
                return s3_error(404, "NoSuchUpload", "unknown upload");
            };
            if upload_key != key {
                return s3_error(400, "InvalidRequest", "upload of another key");
            }
            let listed = listed_parts(&request.body_text());
            if listed.is_empty() || listed.len() != parts.len() {
                return s3_error(400, "InvalidPart", "part list does not match the parts");
            }
            let mut assembled = Vec::new();
            for (index, (number, tag)) in listed.iter().enumerate() {
                let Some(part) = parts.get(number) else {
                    return s3_error(400, "InvalidPart", "unknown part");
                };
                if &etag(part) != tag {
                    return s3_error(400, "InvalidPart", "ETag mismatch");
                }
                if index + 1 < listed.len() && part.len() < MIN_PART_BYTES {
                    return s3_error(400, "EntityTooSmall", "part smaller than 5 MiB");
                }
                assembled.extend_from_slice(part);
            }
            let tag = etag(&assembled);
            state.objects.insert(key.to_string(), assembled);
            state.completed_uploads += 1;
            MockResponse::new(200)
                .header("content-type", "application/xml")
                .body(format!(
                    "<CompleteMultipartUploadResult><Key>{}</Key><ETag>{}</ETag></CompleteMultipartUploadResult>",
                    xml_escape(key),
                    xml_escape(&tag)
                ))
        }
        ("DELETE", Some(upload_id)) => {
            state.uploads.remove(upload_id);
            MockResponse::new(204)
        }
        ("POST", None) if query.contains_key("uploads") => {
            state.next_upload += 1;
            let id = format!("upload-{}", state.next_upload);
            state
                .uploads
                .insert(id.clone(), (key.to_string(), BTreeMap::new()));
            MockResponse::new(200)
                .header("content-type", "application/xml")
                .body(format!(
                    "<InitiateMultipartUploadResult><Key>{}</Key><UploadId>{id}</UploadId></InitiateMultipartUploadResult>",
                    xml_escape(key)
                ))
        }
        ("PUT", None) => {
            if request.header("if-none-match") == Some("*") && state.objects.contains_key(key) {
                return s3_error(
                    412,
                    "PreconditionFailed",
                    "At least one of the pre-conditions you specified did not hold",
                );
            }
            let tag = etag(request.body());
            state
                .objects
                .insert(key.to_string(), request.body().to_vec());
            MockResponse::new(200).header("etag", &tag)
        }
        ("GET", None) => {
            let Some(body) = state.objects.get(key) else {
                return no_such_key();
            };
            match request.header("range") {
                None => MockResponse::new(200)
                    .header("content-type", "application/octet-stream")
                    .header("etag", &etag(body))
                    .body(body.clone()),
                Some(range) => {
                    let parsed = range
                        .strip_prefix("bytes=")
                        .and_then(|r| r.split_once('-'))
                        .and_then(|(a, b)| {
                            Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
                        });
                    match parsed {
                        Some((start, end)) if start < body.len() && start <= end => {
                            let last = end.min(body.len() - 1);
                            MockResponse::new(206)
                                .header(
                                    "content-range",
                                    &format!("bytes {start}-{last}/{}", body.len()),
                                )
                                .body(body[start..=last].to_vec())
                        }
                        _ => MockResponse::new(416)
                            .header("content-range", &format!("bytes */{}", body.len())),
                    }
                }
            }
        }
        ("HEAD", None) => {
            let Some(body) = state.objects.get(key) else {
                return MockResponse::new(404).header("content-length", "0");
            };
            let response = MockResponse::new(200)
                .header("content-type", "application/octet-stream")
                .header("etag", &etag(body))
                .header("last-modified", "Thu, 01 Jan 2026 00:00:00 GMT");
            if state.fault == Some(S3Fault::MissingContentLength) {
                response.header("transfer-encoding", "chunked")
            } else {
                response.header("content-length", &body.len().to_string())
            }
        }
        ("DELETE", None) => {
            state.objects.remove(key);
            MockResponse::new(204)
        }
        _ => s3_error(405, "MethodNotAllowed", "operation not supported"),
    }
}
