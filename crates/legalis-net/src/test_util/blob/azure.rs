//! A mock Azure Blob Storage endpoint that verifies every Shared Key
//! signature.
//!
//! The signature is recomputed here from the request as received, by an
//! implementation separate from the client's signer: the string to sign
//! (verb, the eleven standard headers, the `x-ms-*` headers, the
//! canonicalized resource) and the HMAC-SHA256 under the account key. A
//! mismatch is `403 AuthenticationFailed`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use super::{percent_decode, query_map, sha256_hex, xml_escape};
use crate::error::NetError;
use crate::http::HttpClientOptions;

/// Largest accepted clock difference of a signed request.
pub const MAX_SKEW: Duration = Duration::from_secs(15 * 60);

/// A failure the mock produces (after checking the signature) until
/// cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AzureFault {
    /// Answer every request with this status and an error document.
    Status(u16),
    /// Answer `HEAD` without `Content-Length`.
    MissingContentLength,
    /// Answer listings with a `<Blob>` that has no `<Name>`.
    MalformedList,
}

#[derive(Debug, Default)]
struct AzureState {
    blobs: BTreeMap<String, Vec<u8>>,
    staged: BTreeMap<(String, String), Vec<u8>>,
    committed_block_lists: usize,
    verified: usize,
    page_size: usize,
    fault: Option<AzureFault>,
}

struct Identity {
    account: String,
    key: Vec<u8>,
    container: String,
}

fn lock(state: &Mutex<AzureState>) -> MutexGuard<'_, AzureState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A mock Azure Blob Storage account with one container on
/// `http://127.0.0.1:<port>` (`<endpoint>/<container>/<blob>`).
///
/// Implements Put Blob (with `If-None-Match: *`), Put Block, Put Block
/// List, Get Blob (with `Range`), Get Blob Properties (`HEAD`), Delete
/// Blob and List Blobs with markers.
///
/// ```
/// # fn main() -> Result<(), legalis_net::NetError> {
/// use legalis_net::test_util::blob::MockAzureBlob;
///
/// let azure = MockAzureBlob::start("devaccount", "c2VjcmV0LWtleS1ieXRlcw==", "evidence")?;
/// assert!(azure.endpoint().starts_with("http://127.0.0.1:"));
/// assert_eq!(azure.blob("missing"), None);
/// # Ok(())
/// # }
/// ```
pub struct MockAzureBlob {
    server: MockHttpServer,
    state: Arc<Mutex<AzureState>>,
}

impl fmt::Debug for MockAzureBlob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockAzureBlob")
            .field("endpoint", &self.endpoint())
            .finish_non_exhaustive()
    }
}

impl MockAzureBlob {
    /// Start an account `account` with the Base64 key `key_b64` and one
    /// container.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for a key that is not Base64;
    /// [`NetError::Io`] if the server cannot bind.
    pub fn start(account: &str, key_b64: &str, container: &str) -> Result<Self, NetError> {
        let key = STANDARD
            .decode(key_b64)
            .map_err(|_| NetError::invalid_request("the mock account key is not Base64"))?;
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(AzureState {
            page_size: 5000,
            ..AzureState::default()
        }));
        let identity = Arc::new(Identity {
            account: account.to_string(),
            key,
            container: container.to_string(),
        });
        for method in ["GET", "PUT", "DELETE", "HEAD"] {
            let shared = Arc::clone(&state);
            let identity = Arc::clone(&identity);
            server
                .on_prefix(method, "/")
                .respond_with(move |request| handle(&shared, &identity, request));
        }
        Ok(Self { server, state })
    }

    /// The endpoint URL (the container is the first path segment).
    pub fn endpoint(&self) -> String {
        self.server.base_url()
    }

    /// Client options for this server (proxies off).
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Blobs per List Blobs page (default 5000).
    pub fn set_page_size(&self, size: usize) {
        lock(&self.state).page_size = size.max(1);
    }

    /// Fail as described until [`Self::clear_fault`].
    pub fn set_fault(&self, fault: AzureFault) {
        lock(&self.state).fault = Some(fault);
    }

    /// Answer normally again.
    pub fn clear_fault(&self) {
        lock(&self.state).fault = None;
    }

    /// The stored bytes of blob `name`.
    pub fn blob(&self, name: &str) -> Option<Vec<u8>> {
        lock(&self.state).blobs.get(name).cloned()
    }

    /// How many requests had a valid signature.
    pub fn verified_signatures(&self) -> usize {
        lock(&self.state).verified
    }

    /// How many block lists were committed.
    pub fn committed_block_lists(&self) -> usize {
        lock(&self.state).committed_block_lists
    }

    /// Every request received.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }
}

fn azure_error(status: u16, code: &str, message: &str) -> MockResponse {
    MockResponse::new(status)
        .header("content-type", "application/xml")
        .header("x-ms-error-code", code)
        .body(format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><Error><Code>{code}</Code><Message>{}</Message></Error>",
            xml_escape(message)
        ))
}

/// The string to sign of `request` as received.
fn string_to_sign(account: &str, request: &RecordedRequest) -> String {
    let header = |name: &str| request.header(name).unwrap_or_default().trim().to_string();
    let content_length = match header("content-length").as_str() {
        "0" => String::new(),
        other => other.to_string(),
    };
    let mut lines = vec![
        request.method().to_string(),
        header("content-encoding"),
        header("content-language"),
        content_length,
        header("content-md5"),
        header("content-type"),
        header("date"),
        header("if-modified-since"),
        header("if-match"),
        header("if-none-match"),
        header("if-unmodified-since"),
        header("range"),
    ];
    let mut ms: Vec<(String, String)> = request
        .headers()
        .iter()
        .filter(|(name, _)| name.to_ascii_lowercase().starts_with("x-ms-"))
        .map(|(name, value)| {
            (
                name.to_ascii_lowercase(),
                value.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect();
    ms.sort();
    for (name, value) in ms {
        lines.push(format!("{name}:{value}"));
    }
    let mut resource = format!("/{account}{}", request.path());
    let mut params: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pair in request.query().unwrap_or_default().split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        params
            .entry(percent_decode(name).to_ascii_lowercase())
            .or_default()
            .push(percent_decode(&value.replace('+', " ")));
    }
    for (name, mut values) in params {
        values.sort();
        resource.push_str(&format!("\n{name}:{}", values.join(",")));
    }
    lines.push(resource);
    lines.join("\n")
}

fn verify(identity: &Identity, request: &RecordedRequest) -> Result<(), MockResponse> {
    let denied = |message: &str| azure_error(403, "AuthenticationFailed", message);
    let authorization = request
        .header("authorization")
        .ok_or_else(|| azure_error(404, "ResourceNotFound", "anonymous access is not allowed"))?;
    let (account, signature) = authorization
        .strip_prefix("SharedKey ")
        .and_then(|rest| rest.split_once(':'))
        .ok_or_else(|| denied("not a Shared Key authorization"))?;
    if account != identity.account {
        return Err(denied("wrong account"));
    }
    let date = request
        .header("x-ms-date")
        .ok_or_else(|| denied("x-ms-date missing"))?;
    let time = httpdate::parse_http_date(date).map_err(|_| denied("bad x-ms-date"))?;
    let skew = match SystemTime::now().duration_since(time) {
        Ok(behind) => behind,
        Err(ahead) => ahead.duration(),
    };
    if skew > MAX_SKEW {
        return Err(denied("clock skew too large"));
    }
    if request.header("x-ms-version").is_none() {
        return Err(azure_error(400, "MissingRequiredHeader", "x-ms-version"));
    }
    let expected = crate::digest::hmac_sha256(
        &identity.key,
        string_to_sign(&identity.account, request).as_bytes(),
    )
    .map(|mac| STANDARD.encode(mac))
    .map_err(|_| denied("cannot recompute the signature"))?;
    let same = expected.len() == signature.len()
        && expected
            .bytes()
            .zip(signature.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    if same {
        Ok(())
    } else {
        Err(denied(
            "Server failed to authenticate the request. Make sure the value of Authorization \
             header is formed correctly including the signature.",
        ))
    }
}

fn etag(body: &[u8]) -> String {
    format!("\"0x{}\"", &sha256_hex(body)[..16].to_ascii_uppercase())
}

fn handle(
    state: &Mutex<AzureState>,
    identity: &Identity,
    request: &RecordedRequest,
) -> MockResponse {
    if let Err(response) = verify(identity, request) {
        return response;
    }
    let mut state = lock(state);
    state.verified += 1;
    if let Some(AzureFault::Status(status)) = state.fault {
        return azure_error(status, "InternalError", "injected failure");
    }
    let path = request.path().trim_start_matches('/');
    let (container, name) = match path.split_once('/') {
        Some((container, name)) => (container, percent_decode(name)),
        None => (path, String::new()),
    };
    if container != identity.container {
        return azure_error(
            404,
            "ContainerNotFound",
            "The specified container does not exist.",
        );
    }
    let query = query_map(request.query());
    if name.is_empty() {
        return match (request.method(), query.get("comp").map(String::as_str)) {
            ("GET", Some("list"))
                if query.get("restype").map(String::as_str) == Some("container") =>
            {
                list(&state, &query)
            }
            _ => azure_error(
                400,
                "UnsupportedHttpVerb",
                "container operation not supported",
            ),
        };
    }
    blob(&mut state, request, &name, &query)
}

fn list(state: &AzureState, query: &BTreeMap<String, String>) -> MockResponse {
    let prefix = query.get("prefix").cloned().unwrap_or_default();
    let start: usize = match query.get("marker") {
        Some(marker) => match marker.strip_prefix("m-").and_then(|n| n.parse().ok()) {
            Some(start) => start,
            None => return azure_error(400, "InvalidQueryParameterValue", "bad marker"),
        },
        None => 0,
    };
    let matching: Vec<&String> = state
        .blobs
        .keys()
        .filter(|name| name.starts_with(&prefix))
        .collect();
    let page: Vec<&&String> = matching.iter().skip(start).take(state.page_size).collect();
    let next = start + page.len();
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><EnumerationResults ServiceEndpoint=\"http://mock/\" ContainerName=\"c\"><Prefix>{}</Prefix><MaxResults>{}</MaxResults><Blobs>",
        xml_escape(&prefix),
        state.page_size
    );
    for name in page {
        if state.fault == Some(AzureFault::MalformedList) {
            xml.push_str("<Blob><Properties /></Blob>");
        } else {
            xml.push_str(&format!(
                "<Blob><Name>{}</Name><Properties><Content-Length>{}</Content-Length></Properties></Blob>",
                xml_escape(name),
                state.blobs.get(*name).map_or(0, Vec::len)
            ));
        }
    }
    xml.push_str("</Blobs>");
    if next < matching.len() {
        xml.push_str(&format!("<NextMarker>m-{next}</NextMarker>"));
    } else {
        xml.push_str("<NextMarker />");
    }
    xml.push_str("</EnumerationResults>");
    MockResponse::new(200)
        .header("content-type", "application/xml")
        .body(xml)
}

/// Block ids listed as `<Latest>` in a block list document, in order.
fn listed_blocks(xml: &str) -> Vec<String> {
    xml.split("<Latest>")
        .skip(1)
        .filter_map(|rest| rest.split_once("</Latest>").map(|(id, _)| id.to_string()))
        .collect()
}

fn blob(
    state: &mut AzureState,
    request: &RecordedRequest,
    name: &str,
    query: &BTreeMap<String, String>,
) -> MockResponse {
    let not_found = || azure_error(404, "BlobNotFound", "The specified blob does not exist.");
    match (request.method(), query.get("comp").map(String::as_str)) {
        ("PUT", Some("block")) => {
            let Some(id) = query.get("blockid") else {
                return azure_error(400, "MissingRequiredQueryParameter", "blockid");
            };
            state
                .staged
                .insert((name.to_string(), id.clone()), request.body().to_vec());
            MockResponse::new(201)
        }
        ("PUT", Some("blocklist")) => {
            let mut assembled = Vec::new();
            for id in listed_blocks(&request.body_text()) {
                match state.staged.remove(&(name.to_string(), id)) {
                    Some(block) => assembled.extend_from_slice(&block),
                    None => return azure_error(400, "InvalidBlockList", "unknown block"),
                }
            }
            state.staged.retain(|(blob, _), _| blob != name);
            let tag = etag(&assembled);
            state.blobs.insert(name.to_string(), assembled);
            state.committed_block_lists += 1;
            MockResponse::new(201).header("etag", &tag)
        }
        ("PUT", None) => {
            if request.header("x-ms-blob-type") != Some("BlockBlob") {
                return azure_error(400, "MissingRequiredHeader", "x-ms-blob-type");
            }
            if request.header("if-none-match") == Some("*") && state.blobs.contains_key(name) {
                return azure_error(
                    409,
                    "BlobAlreadyExists",
                    "The specified blob already exists.",
                );
            }
            let tag = etag(request.body());
            state
                .blobs
                .insert(name.to_string(), request.body().to_vec());
            MockResponse::new(201).header("etag", &tag)
        }
        ("GET", None) => {
            let Some(body) = state.blobs.get(name) else {
                return not_found();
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
                        _ => azure_error(416, "InvalidRange", "The range specified is invalid."),
                    }
                }
            }
        }
        ("HEAD", None) => {
            let Some(body) = state.blobs.get(name) else {
                return MockResponse::new(404).header("content-length", "0");
            };
            let response = MockResponse::new(200)
                .header("content-type", "application/octet-stream")
                .header("etag", &etag(body))
                .header("last-modified", "Thu, 01 Jan 2026 00:00:00 GMT");
            if state.fault == Some(AzureFault::MissingContentLength) {
                response.header("transfer-encoding", "chunked")
            } else {
                response.header("content-length", &body.len().to_string())
            }
        }
        ("DELETE", None) => match state.blobs.remove(name) {
            Some(_) => MockResponse::new(202),
            None => not_found(),
        },
        _ => azure_error(400, "UnsupportedHttpVerb", "operation not supported"),
    }
}
