//! The Google Cloud Storage backend (JSON API v1): every request, the
//! OAuth 2.0 token exchange included, is sent by this crate's
//! [`HttpClient`], so each answer has a size limit, retries pause on the
//! injected clock, and the service-account assertion is dated by that
//! clock.
//!
//! Authentication is the service-account flow of RFC 7523: an RS256 JWT
//! (`iss` = the account's e-mail, `scope` = read-write storage, `aud` =
//! the token endpoint, one hour of validity) is exchanged at the token
//! endpoint for a bearer token, which is cached until one minute before it
//! expires and dropped when the store answers `401`.

use std::fmt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeyType, ClassicalPrivateKey};
use tokio::sync::Mutex;

use super::client::ObjectInfo;
use super::common::{METADATA_LIMIT, encode, invalid, partial_content};
use super::config::GcsSettings;
use super::error::{BlobError, scrub};
use crate::error::NetError;
use crate::http::{HttpClient, Request, Response};

const BACKEND: &str = "gcs";
/// The OAuth scope requested for the bearer token.
pub(crate) const SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_write";
/// The JWT-bearer grant type of RFC 7523.
pub(crate) const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const DEFAULT_STORAGE_ENDPOINT: &str = "https://storage.googleapis.com";
const DEFAULT_TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
/// Size limit of the token endpoint's answer.
const TOKEN_ANSWER_LIMIT: u64 = 64 * 1024;
/// Lifetime of the signed assertion.
const ASSERTION_LIFETIME: u64 = 3600;
/// A cached token is replaced this long before it expires.
const TOKEN_MARGIN: Duration = Duration::from_secs(60);

#[derive(serde::Deserialize)]
struct ServiceAccountFile {
    client_email: String,
    private_key: String,
    #[serde(default)]
    token_uri: Option<String>,
}

#[derive(serde::Deserialize)]
struct TokenAnswer {
    access_token: String,
    #[serde(default)]
    expires_in: Option<u64>,
}

#[derive(serde::Deserialize)]
struct TokenError {
    error: String,
}

#[derive(serde::Deserialize)]
struct ObjectResource {
    #[serde(default)]
    size: Option<serde_json::Value>,
    #[serde(default, rename = "contentType")]
    content_type: Option<String>,
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    updated: Option<String>,
}

#[derive(serde::Deserialize)]
struct ObjectList {
    #[serde(default)]
    items: Vec<ListedObject>,
    #[serde(default, rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(serde::Deserialize)]
struct ListedObject {
    name: String,
}

fn backend_error(reason: impl Into<String>) -> NetError {
    BlobError::Backend {
        backend: BACKEND,
        reason: reason.into(),
    }
    .into()
}

pub(crate) struct GcsBackend {
    client_email: String,
    /// The service account's RSA key (RS256 assertions only).
    key: ClassicalPrivateKey,
    token_uri: String,
    bucket_url: String,
    upload_url: String,
    token: Mutex<Option<(String, Instant)>>,
}

impl fmt::Debug for GcsBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GcsBackend")
            .field("client_email", &self.client_email)
            .field("bucket_url", &self.bucket_url)
            .finish_non_exhaustive()
    }
}

impl GcsBackend {
    pub(crate) fn new(settings: &GcsSettings) -> Result<Self, NetError> {
        if settings.bucket.is_empty() {
            return Err(NetError::not_configured("GCS bucket"));
        }
        if settings.service_account_json.trim().is_empty() {
            return Err(NetError::not_configured("GCS service account"));
        }
        let file: ServiceAccountFile = serde_json::from_str(&settings.service_account_json)
            .map_err(|e| {
                // serde's message names the field, never its value.
                backend_error(format!("service account file: {}", scrub(&e.to_string())))
            })?;
        if file.client_email.trim().is_empty() {
            return Err(backend_error("service account file: empty client_email"));
        }
        // Key files pasted through environment variables often carry
        // literal "\n" sequences instead of line breaks.
        let pem = zeroize::Zeroizing::new(file.private_key.replace("\\n", "\n"));
        let key = ClassicalPrivateKey::from_pkcs8_pem(&pem)
            .or_else(|_| ClassicalPrivateKey::rsa_from_pkcs1_pem(&pem))
            .ok()
            .filter(|key| key.key_type() == ClassicalKeyType::Rsa)
            .ok_or_else(|| {
                backend_error(
                    "service account file: private_key is not an RSA key of 2048 to 8192 bits \
                     (PKCS #8 or PKCS #1)",
                )
            })?;
        let token_uri = settings
            .oauth_endpoint
            .clone()
            .or(file.token_uri)
            .unwrap_or_else(|| DEFAULT_TOKEN_ENDPOINT.to_string());
        let endpoint = settings
            .endpoint
            .clone()
            .unwrap_or_else(|| DEFAULT_STORAGE_ENDPOINT.to_string());
        for url in [&token_uri, &endpoint] {
            reqwest::Url::parse(url).map_err(|e| NetError::InvalidUrl {
                url: crate::redact::redact_url(url),
                reason: e.to_string(),
            })?;
        }
        let bucket = encode(&settings.bucket, false);
        Ok(Self {
            client_email: file.client_email,
            key,
            token_uri,
            bucket_url: format!("{endpoint}/storage/v1/b/{bucket}/o"),
            upload_url: format!("{endpoint}/upload/storage/v1/b/{bucket}/o"),
            token: Mutex::new(None),
        })
    }

    /// The signed RS256 assertion for the token request, dated `now`.
    fn assertion(&self, now: SystemTime) -> Result<String, NetError> {
        let iat = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| NetError::invalid_request("the clock is before 1970"))?
            .as_secs();
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = serde_json::json!({
            "iss": self.client_email,
            "scope": SCOPE,
            "aud": self.token_uri,
            "iat": iat,
            "exp": iat + ASSERTION_LIFETIME,
        });
        let claims = URL_SAFE_NO_PAD.encode(claims.to_string());
        let input = format!("{header}.{claims}");
        let signature = self
            .key
            .sign(ClassicalAlgorithm::RsaPkcs1v15Sha256, input.as_bytes())
            .map_err(|_| NetError::Crypto {
                reason: "signing the service-account assertion failed".to_string(),
            })?;
        Ok(format!(
            "{input}.{}",
            URL_SAFE_NO_PAD.encode(signature.as_bytes())
        ))
    }

    /// A bearer token: the cached one while it is valid, otherwise a new
    /// one from the token endpoint.
    async fn token(&self, http: &HttpClient) -> Result<String, NetError> {
        let mut cached = self.token.lock().await;
        let now = http.clock().now();
        if let Some((token, expires)) = cached.as_ref()
            && now.checked_add(TOKEN_MARGIN).is_some_and(|t| t < *expires)
        {
            return Ok(token.clone());
        }
        let assertion = self.assertion(http.clock().wall_time())?;
        let form = format!(
            "grant_type={}&assertion={assertion}",
            encode(GRANT_TYPE, false)
        );
        let request = Request::post(&self.token_uri)?
            .body(form.into_bytes(), "application/x-www-form-urlencoded")?
            .idempotent(true)
            .max_response_bytes(TOKEN_ANSWER_LIMIT);
        let response = http.send_any_status(request).await?;
        match response.status() {
            200 => {}
            400 | 401 | 403 => {
                let code = response
                    .json::<TokenError>()
                    .ok()
                    .map(|e| e.error.chars().take(64).collect::<String>())
                    .unwrap_or_else(|| format!("HTTP {}", response.status()));
                return Err(BlobError::AccessDenied {
                    backend: BACKEND,
                    reason: format!("token endpoint: {}", scrub(&code)),
                }
                .into());
            }
            _ => return Err(failure(response, "")),
        }
        let answer: TokenAnswer = response
            .json()
            .map_err(|_| invalid("the token endpoint answered without an access_token"))?;
        if answer.access_token.is_empty()
            || !answer.access_token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(invalid(
                "the token endpoint answered an unusable access_token",
            ));
        }
        let lifetime = Duration::from_secs(answer.expires_in.unwrap_or(ASSERTION_LIFETIME));
        let expires = now.checked_add(lifetime).unwrap_or(now);
        *cached = Some((answer.access_token.clone(), expires));
        Ok(answer.access_token)
    }

    /// Send `build()` with a bearer token; on `401` the token is dropped
    /// and the request is sent once more with a new one.
    async fn send(
        &self,
        http: &HttpClient,
        build: impl Fn() -> Result<Request, NetError>,
    ) -> Result<Response, NetError> {
        let token = self.token(http).await?;
        let response = http.send_any_status(build()?.bearer_auth(&token)?).await?;
        if response.status() != 401 {
            return Ok(response);
        }
        *self.token.lock().await = None;
        let token = self.token(http).await?;
        http.send_any_status(build()?.bearer_auth(&token)?).await
    }

    fn object_url(&self, key: &str) -> String {
        format!("{}/{}", self.bucket_url, encode(key, false))
    }

    async fn upload(
        &self,
        http: &HttpClient,
        key: &str,
        body: Vec<u8>,
        if_absent: bool,
    ) -> Result<(), NetError> {
        let mut url = format!(
            "{}?uploadType=media&name={}",
            self.upload_url,
            encode(key, false)
        );
        if if_absent {
            url.push_str("&ifGenerationMatch=0");
        }
        let response = self
            .send(http, || {
                Ok(Request::post(&url)?
                    .body(body.clone(), "application/octet-stream")?
                    // Replacing an object with the same bytes is safe to
                    // repeat; a conditional create is not.
                    .idempotent(!if_absent)
                    .max_response_bytes(METADATA_LIMIT))
            })
            .await?;
        match response.status() {
            200 | 201 => Ok(()),
            412 if if_absent => Err(BlobError::AlreadyExists {
                key: key.to_string(),
            }
            .into()),
            _ => Err(failure(response, key)),
        }
    }

    pub(crate) async fn put(
        &self,
        http: &HttpClient,
        key: &str,
        body: Vec<u8>,
    ) -> Result<(), NetError> {
        self.upload(http, key, body, false).await
    }

    pub(crate) async fn put_if_absent(
        &self,
        http: &HttpClient,
        key: &str,
        body: Vec<u8>,
    ) -> Result<(), NetError> {
        self.upload(http, key, body, true).await
    }

    /// Upload `first` and the rest of `reader` through a resumable upload
    /// session in chunks of `part_size` bytes (a multiple of 256 KiB).
    /// One chunk is read ahead to know which one is the last, so memory
    /// use is two chunks. A failed upload's session is cancelled.
    pub(crate) async fn put_resumable<R>(
        &self,
        http: &HttpClient,
        key: &str,
        first: Vec<u8>,
        reader: &mut R,
        part_size: usize,
    ) -> Result<u64, NetError>
    where
        R: tokio::io::AsyncRead + Unpin + Send,
    {
        let start_url = format!(
            "{}?uploadType=resumable&name={}",
            self.upload_url,
            encode(key, false)
        );
        let response = self
            .send(http, || {
                Ok(Request::post(&start_url)?
                    .body(Vec::new(), "application/json")?
                    .header("x-upload-content-type", "application/octet-stream")?
                    .max_response_bytes(METADATA_LIMIT))
            })
            .await?;
        if response.status() != 200 {
            return Err(failure(response, key));
        }
        let session = response
            .header("location")
            .ok_or_else(|| invalid("a resumable upload answer without Location"))?
            .to_string();
        if !same_origin(&session, &self.upload_url) {
            return Err(invalid(
                "the resumable upload session is on another origin than the store",
            ));
        }
        let outcome = self
            .upload_chunks(http, key, &session, first, reader, part_size)
            .await;
        if outcome.is_err() {
            // Best effort: cancel the session (the service answers 499).
            if let Ok(token) = self.token(http).await
                && let Ok(cancel) = Request::delete(&session)
                && let Ok(cancel) = cancel.bearer_auth(&token)
                && let Err(error) = http
                    .send_any_status(cancel.max_response_bytes(METADATA_LIMIT))
                    .await
            {
                tracing::debug!(error = %error, "cancelling a resumable upload failed");
            }
        }
        outcome
    }

    async fn upload_chunks<R>(
        &self,
        http: &HttpClient,
        key: &str,
        session: &str,
        first: Vec<u8>,
        reader: &mut R,
        part_size: usize,
    ) -> Result<u64, NetError>
    where
        R: tokio::io::AsyncRead + Unpin + Send,
    {
        let mut offset = 0u64;
        let mut current = first;
        loop {
            let next = super::client::read_chunk(reader, part_size).await?;
            let length = current.len() as u64;
            let last = next.is_empty();
            let range = match (length, last) {
                (0, _) => format!("bytes */{offset}"),
                (_, true) => format!("bytes {offset}-{}/{}", offset + length - 1, offset + length),
                (_, false) => format!("bytes {offset}-{}/*", offset + length - 1),
            };
            let body = std::mem::take(&mut current);
            let response = self
                .send(http, || {
                    Ok(Request::put(session)?
                        .body(body.clone(), "application/octet-stream")?
                        .header("content-range", &range)?
                        .max_response_bytes(METADATA_LIMIT))
                })
                .await?;
            offset += length;
            match (response.status(), last) {
                (200 | 201, true) => return Ok(offset),
                (308, false) => {
                    let expected = format!("bytes=0-{}", offset - 1);
                    if response.header("range") != Some(expected.as_str()) {
                        return Err(invalid(
                            "the upload session did not persist every byte sent",
                        ));
                    }
                }
                _ => return Err(failure(response, key)),
            }
            current = next;
        }
    }

    pub(crate) async fn get(
        &self,
        http: &HttpClient,
        key: &str,
        limit: u64,
    ) -> Result<Vec<u8>, NetError> {
        let url = format!("{}?alt=media", self.object_url(key));
        let response = self
            .send(http, || Ok(Request::get(&url)?.max_response_bytes(limit)))
            .await?;
        if response.status() != 200 {
            return Err(failure(response, key));
        }
        Ok(response.into_body())
    }

    /// Bytes `start..=end` of the object and the object's total size.
    pub(crate) async fn get_range(
        &self,
        http: &HttpClient,
        key: &str,
        start: u64,
        end: u64,
    ) -> Result<(Vec<u8>, u64), NetError> {
        let url = format!("{}?alt=media", self.object_url(key));
        let response = self
            .send(http, || {
                Ok(Request::get(&url)?
                    .header("range", &format!("bytes={start}-{end}"))?
                    .max_response_bytes(end - start + 1))
            })
            .await?;
        match response.status() {
            206 => partial_content(response, start),
            // An empty object has no satisfiable range.
            416 if start == 0 => Ok((Vec::new(), 0)),
            _ => Err(failure(response, key)),
        }
    }

    pub(crate) async fn head(&self, http: &HttpClient, key: &str) -> Result<ObjectInfo, NetError> {
        let url = self.object_url(key);
        let response = self
            .send(http, || {
                Ok(Request::get(&url)?.max_response_bytes(METADATA_LIMIT))
            })
            .await?;
        if response.status() != 200 {
            return Err(failure(response, key));
        }
        let resource: ObjectResource = response
            .json()
            .map_err(|_| invalid("the object resource is not valid JSON"))?;
        // The JSON API sends the size as a decimal string (uint64).
        let size = match resource.size {
            Some(serde_json::Value::String(text)) => text.parse::<u64>().ok(),
            Some(serde_json::Value::Number(number)) => number.as_u64(),
            _ => None,
        }
        .ok_or_else(|| invalid("the object resource has no valid size"))?;
        let last_modified = match resource.updated {
            Some(text) => Some(
                rfc3339_to_http_date(&text)
                    .ok_or_else(|| invalid("the object resource has an invalid updated time"))?,
            ),
            None => None,
        };
        Ok(ObjectInfo {
            key: key.to_string(),
            size,
            content_type: resource.content_type,
            etag: resource.etag,
            last_modified,
        })
    }

    pub(crate) async fn delete(&self, http: &HttpClient, key: &str) -> Result<(), NetError> {
        let url = self.object_url(key);
        let response = self
            .send(http, || {
                Ok(Request::delete(&url)?.max_response_bytes(METADATA_LIMIT))
            })
            .await?;
        match response.status() {
            200 | 204 => Ok(()),
            _ => Err(failure(response, key)),
        }
    }

    pub(crate) async fn list(
        &self,
        http: &HttpClient,
        prefix: &str,
    ) -> Result<Vec<String>, NetError> {
        let mut keys = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let mut url = format!("{}?fields=items(name),nextPageToken", self.bucket_url);
            if !prefix.is_empty() {
                url.push_str(&format!("&prefix={}", encode(prefix, false)));
            }
            if let Some(token) = &page_token {
                url.push_str(&format!("&pageToken={}", encode(token, false)));
            }
            let response = self
                .send(http, || {
                    Ok(Request::get(&url)?.max_response_bytes(METADATA_LIMIT))
                })
                .await?;
            if response.status() != 200 {
                return Err(failure(response, prefix));
            }
            let page: ObjectList = response
                .json()
                .map_err(|_| invalid("the object listing is not valid JSON"))?;
            keys.extend(page.items.into_iter().map(|item| item.name));
            match page.next_page_token {
                Some(next) if next.is_empty() => return Ok(keys),
                Some(next) if Some(&next) == page_token.as_ref() => {
                    return Err(invalid("the listing repeats its page token"));
                }
                Some(next) => page_token = Some(next),
                None => return Ok(keys),
            }
        }
    }
}

/// Whether `a` and `b` have the same scheme, host and port.
fn same_origin(a: &str, b: &str) -> bool {
    match (reqwest::Url::parse(a), reqwest::Url::parse(b)) {
        (Ok(a), Ok(b)) => {
            a.scheme() == b.scheme()
                && a.host_str() == b.host_str()
                && a.port_or_known_default() == b.port_or_known_default()
        }
        _ => false,
    }
}

/// 10000-01-01T00:00:00Z in unix seconds: the first instant an HTTP date
/// cannot express.
const FIRST_SECOND_OF_10000: u64 = 253_402_300_800;

/// `YYYY-MM-DDTHH:MM:SS[.fraction](Z|+00:00)` as an HTTP date; other
/// offsets are converted.
fn rfc3339_to_http_date(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't')
    {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        if part.bytes().all(|b| b.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = text.get(19..)?;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &fraction[digits..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            if rest.len() != 6 || rest.as_bytes()[3] != b':' {
                return None;
            }
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            sign * (hours * 3600 + minutes * 60)
        }
    };
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    let seconds = u64::try_from(seconds).ok()?;
    // HTTP dates end with the year 9999 (`httpdate` panics beyond it).
    if seconds >= FIRST_SECOND_OF_10000 {
        return None;
    }
    Some(httpdate::fmt_http_date(
        UNIX_EPOCH + Duration::from_secs(seconds),
    ))
}

/// GCS error documents: `{"error": {"code": 403, "message": "...",
/// "errors": [{"reason": "forbidden"}]}}`; the first reason is reported.
fn error_reason(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let reason = value
        .get("error")?
        .get("errors")?
        .get(0)?
        .get("reason")?
        .as_str()?;
    Some(scrub(&reason.chars().take(64).collect::<String>()))
}

fn failure(response: Response, key: &str) -> NetError {
    super::common::failure(BACKEND, response, key, error_reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_times_become_http_dates() {
        assert_eq!(
            rfc3339_to_http_date("2015-06-26T23:39:12.123Z").as_deref(),
            Some("Fri, 26 Jun 2015 23:39:12 GMT")
        );
        assert_eq!(
            rfc3339_to_http_date("2015-06-27T01:39:12+02:00").as_deref(),
            Some("Fri, 26 Jun 2015 23:39:12 GMT")
        );
        for bad in [
            "",
            "2015-06-26",
            "2015-13-01T00:00:00Z",
            "2015-06-26T23:39:12",
            "x",
        ] {
            assert_eq!(rfc3339_to_http_date(bad), None, "{bad:?}");
        }
    }

    /// An `updated` time at or after the year 10000 (a leap second at
    /// the last second of 9999, or an offset that carries past it) is
    /// refused as invalid: formatting it as an HTTP date would panic.
    #[test]
    fn regression_times_past_the_year_9999_are_refused_not_formatted() {
        for text in [
            "9999-12-31T23:59:60Z",
            "9999-12-31T23:59:59-23:59",
            "9999-12-31T12:00:00.5-12:00",
        ] {
            let outcome = std::panic::catch_unwind(|| rfc3339_to_http_date(text));
            assert!(matches!(outcome, Ok(None)), "{text:?}");
        }
        assert_eq!(
            rfc3339_to_http_date("9999-12-31T23:59:59Z").as_deref(),
            Some("Fri, 31 Dec 9999 23:59:59 GMT")
        );
        assert_eq!(rfc3339_to_http_date("1969-12-31T23:59:59Z"), None);
    }

    #[test]
    fn error_documents_yield_their_reason() {
        let body = r#"{"error":{"code":403,"message":"m","errors":[{"reason":"forbidden"}]}}"#;
        assert_eq!(error_reason(body).as_deref(), Some("forbidden"));
        assert_eq!(error_reason("<html>"), None);
    }

    /// A service-account file around `pem`, the key's line breaks written
    /// either as JSON escapes (real line breaks after decoding) or as the
    /// literal two characters `\n` (keys pasted through environment
    /// variables).
    fn account(pem: &str, literal_backslash_n: bool) -> GcsSettings {
        let pem = if literal_backslash_n {
            pem.replace('\n', "\\n")
        } else {
            pem.to_string()
        };
        let json = serde_json::json!({
            "client_email": "svc@project.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token",
        });
        GcsSettings::new("bucket", &json.to_string())
    }

    /// Real key files (OpenSSL 4.1 `genpkey`, `tests/data/gcs`) in the forms
    /// service-account files carry: PKCS #8 and PKCS #1, line breaks as JSON
    /// escapes or as literal `\n`, with and without a trailing newline.
    /// The RS256 assertion verifies under the key's public half.
    #[test]
    fn service_account_keys_load_in_every_written_form() -> Result<(), NetError> {
        use legalis_crypto::external::{
            ExternalDigest, ExternalKeyPolicy, ExternalPublicKey, ExternalScheme,
        };
        let pkcs8 = include_str!("../../tests/data/gcs/rsa2048-pkcs8.pem");
        let pkcs1 = include_str!("../../tests/data/gcs/rsa2048-pkcs1.pem");
        for pem in [pkcs8, pkcs1, pkcs8.trim_end(), pkcs1.trim_end()] {
            for literal in [false, true] {
                let backend = GcsBackend::new(&account(pem, literal))?;
                let token = backend.assertion(SystemTime::now())?;
                let (input, signature) = token
                    .rsplit_once('.')
                    .ok_or_else(|| NetError::protocol("an assertion without a signature part"))?;
                let signature = URL_SAFE_NO_PAD
                    .decode(signature)
                    .map_err(|_| NetError::protocol("signature not base64url"))?;
                let public = ExternalPublicKey::from_classical(backend.key.public_key().clone());
                public
                    .verify(
                        &ExternalKeyPolicy::default(),
                        &ExternalScheme::rsa_pkcs1v15(ExternalDigest::Sha256),
                        input.as_bytes(),
                        &signature,
                    )
                    .map_err(|e| NetError::Crypto {
                        reason: e.to_string(),
                    })?;
            }
        }
        Ok(())
    }

    /// Regression (behaviour change): the RSA key policy is now
    /// legalis-crypto's (2048 to 8192 bits). A 1024-bit service-account key
    /// was accepted by the former `oxicrypto-sig` signer, which applied no
    /// size floor, and signed RS256 assertions with it. An EC key stays
    /// refused, as before.
    #[test]
    fn regression_weak_and_non_rsa_service_account_keys_are_refused() {
        for pem in [
            include_str!("../../tests/data/gcs/rsa1024-pkcs8.pem"),
            include_str!("../../tests/data/gcs/ec-p256-pkcs8.pem"),
        ] {
            let err = GcsBackend::new(&account(pem, false)).err();
            assert!(matches!(err, Some(NetError::Blob(_))), "{err:?}");
            assert!(format!("{err:?}").contains("not an RSA key"), "{err:?}");
        }
    }

    #[test]
    fn unusable_service_accounts_are_typed_errors() {
        let missing = GcsSettings::new("bucket", "");
        assert!(matches!(GcsBackend::new(&missing), Err(ref e) if e.is_not_configured()));
        let not_json = GcsSettings::new("bucket", "{not json");
        assert!(matches!(GcsBackend::new(&not_json), Err(NetError::Blob(_))));
        let bad_key = GcsSettings::new(
            "bucket",
            r#"{"client_email":"a@b.iam","private_key":"-----BEGIN PRIVATE KEY-----\nAQID\n-----END PRIVATE KEY-----\n"}"#,
        );
        let err = GcsBackend::new(&bad_key).err();
        assert!(matches!(err, Some(NetError::Blob(_))), "{err:?}");
        assert!(!format!("{err:?}").contains("AQID"));
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    use proptest::prelude::*;

    fn samples() -> Vec<Vec<u8>> {
        [
            &b"2015-06-26T23:39:12.123456789+02:00"[..],
            b"9999-12-31T23:59:59Z",
            br#"{"error":{"code":403,"message":"denied","errors":[{"reason":"forbidden","message":"x"}]}}"#,
            br#"{"name":"k","size":"18446744073709551615","contentType":"text/plain","updated":"2015-06-26T23:39:12Z","etag":"CJ"}"#,
        ]
        .iter()
        .map(|s| s.to_vec())
        .collect()
    }

    fn parse(data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let _ = rfc3339_to_http_date(&text);
        let _ = error_reason(&text);
        if let Ok(resource) = serde_json::from_slice::<ObjectResource>(data) {
            let _ = match resource.size {
                Some(serde_json::Value::String(text)) => text.parse::<u64>().ok(),
                Some(serde_json::Value::Number(number)) => number.as_u64(),
                _ => None,
            };
            if let Some(updated) = resource.updated {
                let _ = rfc3339_to_http_date(&updated);
            }
        }
    }

    /// Every truncation, bit flip and number edit (years, offsets,
    /// fractions and sizes at and beyond their limits) of valid times,
    /// error documents and object resources returns.
    #[test]
    fn every_mutation_of_valid_answers_returns() {
        for sample in samples() {
            for cut in crate::fuzz_support::every_truncation(&sample) {
                parse(cut);
            }
            for flipped in crate::fuzz_support::every_bit_flip(&sample) {
                parse(&flipped);
            }
            for edited in crate::fuzz_support::every_field_edit(&sample, true) {
                parse(&edited);
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn structurally_mutated_answers_never_panic(
            data in crate::fuzz_support::one_mutated_text(samples()),
        ) {
            parse(&data);
        }

        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
            parse(&data);
        }
    }
}
