//! Git LFS: pointer files and the client of the Batch API.
//!
//! Written from the specification in the Git LFS repository: `docs/spec.md`
//! (pointer files), `docs/api/batch.md` and `docs/api/basic-transfers.md`.

use super::LfsConfig;
use super::objects::MAX_OBJECT_BYTES;
use crate::endpoint::{is_loopback, origin};
use crate::runtime::block_on_scoped;
use crate::service_error::{ServiceError, ServiceResult};
use legalis_net::http::{HttpClient, Request, RetryPolicy};
use legalis_net::redact::{REDACTED, redact_url};
use legalis_net::{HttpClientOptions, NetError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

const SPEC: &str = "https://git-lfs.github.com/spec/v1";
const MEDIA_TYPE: &str = "application/vnd.git-lfs+json";
/// A pointer file is shorter than this (specification, "The Pointer").
const MAX_POINTER_BYTES: usize = 1024;
/// Largest answer of the Batch API for one object.
const MAX_ANSWER_BYTES: u64 = 1024 * 1024;

/// A Git LFS pointer: what the repository holds in place of a large file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LfsPointer {
    oid: String,
    size: u64,
}

impl LfsPointer {
    /// The pointer to a content.
    #[must_use]
    pub fn of(content: &[u8]) -> Self {
        Self {
            oid: crate::hashing::sha256_hex(content),
            size: content.len() as u64,
        }
    }

    /// The SHA-256 of the content in lowercase hexadecimal.
    #[must_use]
    pub fn oid(&self) -> &str {
        &self.oid
    }

    /// The length of the content in bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Whether a file looks like a pointer, well-formed or not.
    #[must_use]
    pub fn is_pointer(file: &[u8]) -> bool {
        file.starts_with(b"version https://git-lfs.github.com/spec/")
    }

    /// Reads a pointer file.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Integrity`] for a file that is not a pointer of
    /// version 1; [`ServiceError::Unsupported`] for one that names a Git LFS
    /// extension, because the content is then not the original file.
    pub fn parse(file: &[u8]) -> ServiceResult<Self> {
        let malformed = |what: &str| ServiceError::Integrity(format!("Git LFS pointer: {what}"));
        if file.len() >= MAX_POINTER_BYTES {
            return Err(malformed("too long"));
        }
        let text = std::str::from_utf8(file).map_err(|_| malformed("not UTF-8"))?;
        let mut lines = text.lines();
        if lines.next() != Some(&format!("version {SPEC}")) {
            return Err(malformed("not a pointer of version 1"));
        }
        let (mut oid, mut size) = (None, None);
        for line in lines {
            let (key, value) = line
                .split_once(' ')
                .ok_or_else(|| malformed("a line without a value"))?;
            match key {
                "oid" if oid.is_none() => {
                    let hex = value
                        .strip_prefix("sha256:")
                        .filter(|hex| {
                            hex.len() == 64
                                && hex
                                    .bytes()
                                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                        })
                        .ok_or_else(|| malformed("the oid is not a SHA-256"))?;
                    oid = Some(hex.to_string());
                }
                "size" if size.is_none() => {
                    let digits = value.bytes().all(|b| b.is_ascii_digit());
                    size = value.parse().ok().filter(|_| digits);
                    if size.is_none() {
                        return Err(malformed("the size is not a number"));
                    }
                }
                key if key.starts_with("ext-") => {
                    return Err(ServiceError::unsupported(format!(
                        "the Git LFS extension {key:?}"
                    )));
                }
                _ => return Err(malformed("an unknown or repeated key")),
            }
        }
        match (oid, size) {
            (Some(oid), Some(size)) => Ok(Self { oid, size }),
            _ => Err(malformed("oid or size is missing")),
        }
    }

    /// Checks that a content is the one the pointer names.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Integrity`] when its length or its SHA-256 is another.
    pub fn check(&self, content: &[u8]) -> ServiceResult<()> {
        if Self::of(content) == *self {
            Ok(())
        } else {
            Err(ServiceError::Integrity(format!(
                "the content is not the Git LFS object {}",
                self.oid
            )))
        }
    }
}

impl fmt::Display for LfsPointer {
    /// The content of the pointer file.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "version {SPEC}\noid sha256:{}\nsize {}\n",
            self.oid, self.size
        )
    }
}

/// A client of a Git LFS server.
///
/// The credentials are sent to the configured server and to transfer addresses
/// of the same origin (scheme, host and port) for which the server gave no
/// authorization of its own, and to nobody else. They are refused over
/// unencrypted HTTP, except to the loopback interface.
#[derive(Clone)]
pub struct LfsClient {
    config: LfsConfig,
    authorization: Option<String>,
    /// Shared, because `AssertUnwindSafe` cannot be cloned.
    options: Arc<AssertUnwindSafe<HttpClientOptions>>,
    retry: RetryPolicy,
}

impl fmt::Debug for LfsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LfsClient")
            .field("server_url", &redact_url(&self.config.server_url))
            .field("size_threshold", &self.config.size_threshold)
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| REDACTED),
            )
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct ObjectRef<'a> {
    oid: &'a str,
    size: u64,
}

impl<'a> From<&'a LfsPointer> for ObjectRef<'a> {
    fn from(pointer: &'a LfsPointer) -> Self {
        Self {
            oid: &pointer.oid,
            size: pointer.size,
        }
    }
}

#[derive(Serialize)]
struct BatchRequest<'a> {
    operation: &'a str,
    transfers: [&'a str; 1],
    objects: [ObjectRef<'a>; 1],
    hash_algo: &'a str,
}

#[derive(Deserialize)]
struct BatchAnswer {
    transfer: Option<String>,
    hash_algo: Option<String>,
    objects: Vec<AnsweredObject>,
}

#[derive(Deserialize)]
struct AnsweredObject {
    oid: String,
    size: u64,
    #[serde(default)]
    authenticated: Option<bool>,
    #[serde(default)]
    actions: Option<BTreeMap<String, Action>>,
    error: Option<ObjectError>,
}

#[derive(Deserialize)]
struct Action {
    href: String,
    #[serde(default)]
    header: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct ObjectError {
    code: i64,
    message: String,
}

fn refused_or(err: NetError) -> ServiceError {
    match err {
        NetError::Status { status, .. } if matches!(status, 401 | 403) => {
            ServiceError::Refused(format!("the Git LFS server answered {status}"))
        }
        other => other.into(),
    }
}

fn protocol(what: impl fmt::Display) -> ServiceError {
    ServiceError::Integrity(format!("answer of the Git LFS server: {what}"))
}

impl LfsClient {
    /// A client for the configured server.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] when Git LFS is not enabled or has no
    /// server; [`ServiceError::InvalidInput`] for an address that is no plain
    /// `http` or `https` URL (credentials do not belong into it).
    pub fn new(config: LfsConfig) -> ServiceResult<Self> {
        if !config.enabled {
            return Err(ServiceError::not_configured("Git LFS (it is not enabled)"));
        }
        if config.server_url.is_empty() {
            return Err(ServiceError::not_configured("the Git LFS server"));
        }
        let url = Request::get(&config.server_url)?.url().to_string();
        if url.contains(['?', '#']) || origin(&url).contains('@') {
            return Err(ServiceError::invalid(
                "the address of the Git LFS server has a query, a fragment or credentials in it",
            ));
        }
        Ok(Self {
            config,
            authorization: None,
            options: Arc::new(AssertUnwindSafe(HttpClientOptions::new())),
            retry: RetryPolicy::new(),
        })
    }

    /// Identifies with a user name and a password or access token.
    #[must_use]
    pub fn with_basic_auth(mut self, user: &str, password: &str) -> Self {
        let pair = legalis_crypto::encoding::base64_encode(format!("{user}:{password}").as_bytes());
        self.authorization = Some(format!("Basic {pair}"));
        self
    }

    /// Identifies with a bearer token.
    #[must_use]
    pub fn with_bearer_token(mut self, token: &str) -> Self {
        self.authorization = Some(format!("Bearer {token}"));
        self
    }

    /// HTTP options of the requests: private certificate authorities, proxies,
    /// time limits. Redirects are never followed.
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.options = Arc::new(AssertUnwindSafe(options));
        self
    }

    /// Which failed requests are repeated, and how often.
    #[must_use]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// The configuration of the client.
    #[must_use]
    pub fn config(&self) -> &LfsConfig {
        &self.config
    }

    /// Stores a content on the server and returns the pointer to it. A content
    /// that the server already has is not sent again.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for more than 64 MiB, which
    /// [`Self::download`] does not read either;
    /// [`ServiceError::Refused`] when the server refuses the credentials or
    /// the object; network failures; an answer that is not understood.
    pub fn upload(&self, content: &[u8]) -> ServiceResult<LfsPointer> {
        block_on_scoped(self.upload_async(content))?
    }

    /// [`Self::upload`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::upload`].
    pub async fn upload_async(&self, content: &[u8]) -> ServiceResult<LfsPointer> {
        if content.len() as u64 > MAX_OBJECT_BYTES {
            return Err(ServiceError::invalid(format!(
                "the content has {} bytes, at most {MAX_OBJECT_BYTES} are stored",
                content.len()
            )));
        }
        let pointer = LfsPointer::of(content);
        let http = self.http()?;
        let object = self.batch(&http, "upload", &pointer).await?;
        let actions = object.actions.as_ref();
        // Without an upload action the server has the object.
        let Some(upload) = actions.and_then(|actions| actions.get("upload")) else {
            return Ok(pointer);
        };
        let request = Request::put(&upload.href)?.body(content, "application/octet-stream")?;
        let request = self.prepare(request, upload, &object)?;
        http.send(request).await.map_err(refused_or)?;
        if let Some(verify) = actions.and_then(|actions| actions.get("verify")) {
            let request = Request::post(&verify.href)?
                .json(&ObjectRef::from(&pointer))?
                .header("content-type", MEDIA_TYPE)?
                .header("accept", MEDIA_TYPE)?
                .idempotent(true);
            let request = self.prepare(request, verify, &object)?;
            http.send(request).await.map_err(refused_or)?;
        }
        Ok(pointer)
    }

    /// Reads the content of a pointer from the server and checks its length
    /// and its SHA-256.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] when the server refuses the credentials or
    /// does not have the object; [`ServiceError::Integrity`] for another
    /// content; network failures.
    pub fn download(&self, pointer: &LfsPointer) -> ServiceResult<Vec<u8>> {
        block_on_scoped(self.download_async(pointer))?
    }

    /// [`Self::download`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::download`].
    pub async fn download_async(&self, pointer: &LfsPointer) -> ServiceResult<Vec<u8>> {
        if pointer.size > MAX_OBJECT_BYTES {
            return Err(ServiceError::invalid(format!(
                "the Git LFS object has {} bytes, at most {MAX_OBJECT_BYTES} are read",
                pointer.size
            )));
        }
        let http = self.http()?;
        let object = self.batch(&http, "download", pointer).await?;
        let download = object
            .actions
            .as_ref()
            .and_then(|actions| actions.get("download"))
            .ok_or_else(|| protocol("no address to download the object from"))?;
        let request = self.prepare(Request::get(&download.href)?, download, &object)?;
        let answer = http
            .send(request.max_response_bytes(pointer.size))
            .await
            .map_err(refused_or)?;
        let content = answer.into_body();
        pointer.check(&content)?;
        Ok(content)
    }

    fn http(&self) -> ServiceResult<HttpClient> {
        Ok(HttpClient::builder(self.options.0.clone().max_redirects(0))
            .retry_policy(self.retry.clone())
            .max_response_bytes(MAX_ANSWER_BYTES)
            .build()?)
    }

    fn authorize(&self, request: Request) -> ServiceResult<Request> {
        let Some(authorization) = &self.authorization else {
            return Ok(request);
        };
        if !request.url().starts_with("https://") && !is_loopback(request.url()) {
            return Err(ServiceError::Refused(
                "credentials are not sent to a Git LFS server over unencrypted HTTP".to_string(),
            ));
        }
        Ok(request.header("authorization", authorization)?)
    }

    async fn batch(
        &self,
        http: &HttpClient,
        operation: &str,
        pointer: &LfsPointer,
    ) -> ServiceResult<AnsweredObject> {
        let url = format!(
            "{}/objects/batch",
            self.config.server_url.trim_end_matches('/')
        );
        let request = Request::post(&url)?
            .json(&BatchRequest {
                operation,
                transfers: ["basic"],
                objects: [pointer.into()],
                hash_algo: "sha256",
            })?
            .header("content-type", MEDIA_TYPE)?
            .header("accept", MEDIA_TYPE)?
            // It asks for addresses and changes nothing.
            .idempotent(true);
        let answer: BatchAnswer = http
            .send(self.authorize(request)?)
            .await
            .map_err(refused_or)?
            .json()?;
        if answer.transfer.is_some_and(|name| name != "basic") {
            return Err(protocol("a transfer method that was not offered"));
        }
        if answer.hash_algo.is_some_and(|name| name != "sha256") {
            return Err(protocol("a hash algorithm that was not offered"));
        }
        let object = answer
            .objects
            .into_iter()
            .find(|object| object.oid == pointer.oid)
            .ok_or_else(|| protocol("the object is missing in it"))?;
        if let Some(error) = object.error {
            let message: String = error.message.chars().take(200).collect();
            return Err(ServiceError::Refused(format!(
                "the Git LFS server refuses the object {} ({}): {message:?}",
                pointer.oid, error.code
            )));
        }
        if object.size != pointer.size {
            return Err(protocol("another size for the object"));
        }
        Ok(object)
    }

    /// Adds the headers of an action, and the own credentials where the action
    /// stays with the configured server and brings none.
    fn prepare(
        &self,
        mut request: Request,
        action: &Action,
        object: &AnsweredObject,
    ) -> ServiceResult<Request> {
        let server = Request::get(&self.config.server_url)?.url().to_string();
        if server.starts_with("https://") && !request.url().starts_with("https://") {
            return Err(ServiceError::Refused(
                "the Git LFS server sent an unencrypted transfer address".to_string(),
            ));
        }
        let mut authorized = object.authenticated == Some(true);
        for (name, value) in action.header.iter().flatten() {
            let lower = name.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "host" | "content-length" | "transfer-encoding" | "connection"
            ) {
                // The HTTP client sets these from the request itself.
                continue;
            }
            authorized |= lower == "authorization";
            request = request.header(name, value)?;
        }
        if !authorized && origin(request.url()) == origin(&server) {
            request = self.authorize(request)?;
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests;
