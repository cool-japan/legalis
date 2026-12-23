//! AWS Signature Version 4 request signing (`AWS4-HMAC-SHA256`).
//!
//! [`SigV4Signer`] produces both forms defined by AWS:
//!
//! - the header form ([`SigV4Signer::sign_headers`]): `X-Amz-Date`,
//!   optionally `X-Amz-Security-Token` and `X-Amz-Content-Sha256`, and an
//!   `Authorization` header;
//! - the presigned-URL form ([`SigV4Signer::presign`]): the same signature
//!   carried in `X-Amz-*` query parameters.
//!
//! The signer implements [`crate::http::RequestSigner`], so requests sent
//! through [`crate::http::HttpClient`] are re-signed on every retry.
//!
//! Signing follows the AWS specification: canonical request (method,
//! canonical URI, canonical query string, canonical headers, signed headers,
//! payload hash), string to sign (`AWS4-HMAC-SHA256`, timestamp, credential
//! scope, hash of the canonical request) and the derived key
//! `HMAC(HMAC(HMAC(HMAC("AWS4" + secret, date), region), service),
//! "aws4_request")`. Services other than S3 encode the request path a
//! second time; S3 ([`SigV4Signer::s3`]) encodes it once and uses
//! `UNSIGNED-PAYLOAD` for presigned URLs.
//!
//! ```
//! use std::time::{Duration, UNIX_EPOCH};
//! use legalis_net::http::{Headers, Method};
//! use legalis_net::sigv4::{Credentials, SigV4Signer};
//!
//! // The `get-vanilla` case of the AWS SigV4 test suite.
//! let signer = SigV4Signer::new(
//!     Credentials::new("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY"),
//!     "us-east-1",
//!     "service",
//! )?;
//! let mut headers = Headers::new();
//! let now = UNIX_EPOCH + Duration::from_secs(1_440_938_160); // 2015-08-30T12:36:00Z
//! let details = signer.sign_headers(Method::Get, "https://example.amazonaws.com/", &mut headers, b"", now)?;
//! assert_eq!(details.signature(), "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31");
//! assert_eq!(headers.get("x-amz-date"), Some("20150830T123600Z"));
//! # Ok::<(), legalis_net::NetError>(())
//! ```

pub(crate) mod canonical;

use std::fmt;
use std::time::{Duration, SystemTime};

use canonical::{
    amz_date, canonical_header_value, canonical_query, canonical_uri, query_pairs, uri_encode,
};

use crate::digest::{hmac_sha256, sha256_hex};
use crate::error::NetError;
use crate::http::{Headers, Method, RequestSigner, SigningRequest};
use crate::redact::redact_url;

/// The algorithm identifier.
pub const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// Payload hash used when the body is not signed.
pub const UNSIGNED_PAYLOAD: &str = "UNSIGNED-PAYLOAD";
/// Longest validity of a presigned URL (7 days).
pub const MAX_PRESIGN_EXPIRY: Duration = Duration::from_secs(604_800);

/// Headers never included in the signature (they are added or changed by
/// proxies and HTTP stacks).
const UNSIGNED_HEADERS: &[&str] = &[
    "authorization",
    "user-agent",
    "expect",
    "connection",
    "transfer-encoding",
    "x-amzn-trace-id",
];

/// AWS credentials. The secret and session token never appear in `Debug`
/// output.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &crate::redact::REDACTED)
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| crate::redact::REDACTED),
            )
            .finish()
    }
}

impl Credentials {
    /// Long-term credentials.
    pub fn new(access_key_id: impl Into<String>, secret_access_key: impl Into<String>) -> Self {
        Self {
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            session_token: None,
        }
    }

    /// Add the session token of temporary (STS) credentials.
    pub fn with_session_token(mut self, token: impl Into<String>) -> Self {
        self.session_token = Some(token.into());
        self
    }

    /// The access key id.
    pub fn access_key_id(&self) -> &str {
        &self.access_key_id
    }
}

/// How the payload enters the signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PayloadSigning {
    /// The hex SHA-256 of the body.
    BodyHash,
    /// The literal `UNSIGNED-PAYLOAD`.
    Unsigned,
}

/// The intermediate and final values of one signature, for diagnostics and
/// tests against published vectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureDetails {
    canonical_request: String,
    string_to_sign: String,
    signed_headers: String,
    signature: String,
}

impl SignatureDetails {
    /// The canonical request.
    pub fn canonical_request(&self) -> &str {
        &self.canonical_request
    }

    /// The string to sign.
    pub fn string_to_sign(&self) -> &str {
        &self.string_to_sign
    }

    /// The `;`-separated signed header names.
    pub fn signed_headers(&self) -> &str {
        &self.signed_headers
    }

    /// The hex signature.
    pub fn signature(&self) -> &str {
        &self.signature
    }
}

/// A presigned URL and how it was computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresignedUrl {
    url: String,
    details: SignatureDetails,
}

impl PresignedUrl {
    /// The URL carrying the signature (a bearer credential: do not log it;
    /// use [`crate::redact::redact_url`]).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The signature details.
    pub fn details(&self) -> &SignatureDetails {
        &self.details
    }
}

/// Signs requests for one AWS region and service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigV4Signer {
    credentials: Credentials,
    region: String,
    service: String,
    double_encode_path: bool,
    header_payload: PayloadSigning,
    presign_payload: PayloadSigning,
    content_sha256_header: bool,
}

impl SigV4Signer {
    /// A signer for `service` in `region` (for example `"kms"`,
    /// `"eu-west-1"`): path encoded twice, payload hashed, no
    /// `X-Amz-Content-Sha256` header.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] if the access key id, secret, region or
    /// service is empty.
    pub fn new(
        credentials: Credentials,
        region: impl Into<String>,
        service: impl Into<String>,
    ) -> Result<Self, NetError> {
        let region = region.into();
        let service = service.into();
        if credentials.access_key_id.is_empty() || credentials.secret_access_key.is_empty() {
            return Err(NetError::not_configured("AWS credentials"));
        }
        if region.is_empty() {
            return Err(NetError::not_configured("AWS region"));
        }
        if service.is_empty() {
            return Err(NetError::not_configured("AWS service name"));
        }
        Ok(Self {
            credentials,
            region,
            service,
            double_encode_path: true,
            header_payload: PayloadSigning::BodyHash,
            presign_payload: PayloadSigning::BodyHash,
            content_sha256_header: false,
        })
    }

    /// A signer for Amazon S3 (and S3-compatible stores) in `region`: path
    /// encoded once and not normalized, `X-Amz-Content-Sha256` sent with header signatures,
    /// `UNSIGNED-PAYLOAD` in presigned URLs.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn s3(credentials: Credentials, region: impl Into<String>) -> Result<Self, NetError> {
        Ok(Self::new(credentials, region, "s3")?
            .double_encode_path(false)
            .content_sha256_header(true)
            .presign_payload(PayloadSigning::Unsigned))
    }

    /// Whether the path is normalized (dot segments resolved, repeated
    /// slashes collapsed) and encoded a second time: true, the default, for
    /// every service except S3; false for S3, whose object keys are signed
    /// exactly as sent.
    pub fn double_encode_path(mut self, double: bool) -> Self {
        self.double_encode_path = double;
        self
    }

    /// Payload treatment for header signatures.
    pub fn header_payload(mut self, payload: PayloadSigning) -> Self {
        self.header_payload = payload;
        self
    }

    /// Payload treatment for presigned URLs.
    pub fn presign_payload(mut self, payload: PayloadSigning) -> Self {
        self.presign_payload = payload;
        self
    }

    /// Whether header signatures add (and sign) `X-Amz-Content-Sha256`.
    pub fn content_sha256_header(mut self, send: bool) -> Self {
        self.content_sha256_header = send;
        self
    }

    /// The region.
    pub fn region(&self) -> &str {
        &self.region
    }

    /// The service.
    pub fn service(&self) -> &str {
        &self.service
    }

    /// Sign in the header form: adds `X-Amz-Date`, `X-Amz-Security-Token`
    /// (temporary credentials), `X-Amz-Content-Sha256` (when enabled) and
    /// `Authorization` to `headers`. Every other header in `headers` is
    /// signed, plus `Host` derived from `url` when absent.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`], [`NetError::InvalidRequest`] (time before
    /// 1970), [`NetError::InvalidHeader`], [`NetError::Crypto`].
    pub fn sign_headers(
        &self,
        method: Method,
        url: &str,
        headers: &mut Headers,
        body: &[u8],
        now: SystemTime,
    ) -> Result<SignatureDetails, NetError> {
        let parsed = parse_url(url)?;
        let (date, stamp) = amz_date(now)?;
        let payload_hash = payload_hash(self.header_payload, body)?;
        headers.remove("authorization");
        headers.insert("x-amz-date", &stamp)?;
        if let Some(token) = &self.credentials.session_token {
            headers.insert("x-amz-security-token", token)?;
        }
        if self.content_sha256_header {
            headers.insert("x-amz-content-sha256", &payload_hash)?;
        }
        let pairs = query_pairs(parsed.query());
        let details = self.compute(
            method,
            &parsed,
            headers,
            &pairs,
            &payload_hash,
            &date,
            &stamp,
        )?;
        let authorization = format!(
            "{ALGORITHM} Credential={}/{}, SignedHeaders={}, Signature={}",
            self.credentials.access_key_id,
            self.scope(&date),
            details.signed_headers,
            details.signature
        );
        headers.insert("authorization", &authorization)?;
        Ok(details)
    }

    /// Sign in the presigned-URL form, valid for `expires` (at most
    /// [`MAX_PRESIGN_EXPIRY`]). `headers` are the headers the eventual
    /// request will carry and that should be signed (often none: `Host` is
    /// always signed).
    ///
    /// # Errors
    ///
    /// As [`Self::sign_headers`], and [`NetError::InvalidRequest`] for an
    /// expiry of zero or above the maximum.
    pub fn presign(
        &self,
        method: Method,
        url: &str,
        headers: &Headers,
        expires: Duration,
        now: SystemTime,
    ) -> Result<PresignedUrl, NetError> {
        if expires.is_zero() || expires > MAX_PRESIGN_EXPIRY {
            return Err(NetError::invalid_request(
                "presigned URLs must expire after 1 s to 7 days",
            ));
        }
        let parsed = parse_url(url)?;
        let (date, stamp) = amz_date(now)?;
        let payload_hash = payload_hash(self.presign_payload, b"")?;
        let signed_headers = self.signed_header_names(&parsed, headers);
        let mut added: Vec<(String, String)> = vec![
            ("X-Amz-Algorithm".to_string(), ALGORITHM.to_string()),
            (
                "X-Amz-Credential".to_string(),
                format!("{}/{}", self.credentials.access_key_id, self.scope(&date)),
            ),
            ("X-Amz-Date".to_string(), stamp.clone()),
            ("X-Amz-Expires".to_string(), expires.as_secs().to_string()),
            ("X-Amz-SignedHeaders".to_string(), signed_headers.join(";")),
        ];
        if let Some(token) = &self.credentials.session_token {
            added.push(("X-Amz-Security-Token".to_string(), token.clone()));
        }
        let mut pairs = query_pairs(parsed.query());
        pairs.extend(
            added
                .iter()
                .map(|(n, v)| (n.as_bytes().to_vec(), v.as_bytes().to_vec())),
        );
        let details = self.compute(
            method,
            &parsed,
            headers,
            &pairs,
            &payload_hash,
            &date,
            &stamp,
        )?;

        let mut base = parsed.clone();
        base.set_query(None);
        base.set_fragment(None);
        let mut query: Vec<String> = parsed
            .query()
            .filter(|q| !q.is_empty())
            .map(|q| vec![q.to_string()])
            .unwrap_or_default();
        query.extend(added.iter().map(|(n, v)| {
            format!(
                "{}={}",
                uri_encode(n.as_bytes(), false),
                uri_encode(v.as_bytes(), false)
            )
        }));
        query.push(format!("X-Amz-Signature={}", details.signature));
        let url = format!("{}?{}", base.as_str(), query.join("&"));
        Ok(PresignedUrl { url, details })
    }

    fn scope(&self, date: &str) -> String {
        format!("{date}/{}/{}/aws4_request", self.region, self.service)
    }

    fn signed_header_names(&self, url: &reqwest::Url, headers: &Headers) -> Vec<String> {
        let mut names: Vec<String> = headers
            .iter()
            .map(|(n, _)| n.to_string())
            .filter(|n| !UNSIGNED_HEADERS.contains(&n.as_str()))
            .collect();
        if url.host_str().is_some() && !names.iter().any(|n| n == "host") {
            names.push("host".to_string());
        }
        names.sort();
        names.dedup();
        names
    }

    #[allow(clippy::too_many_arguments)]
    fn compute(
        &self,
        method: Method,
        url: &reqwest::Url,
        headers: &Headers,
        query: &[(Vec<u8>, Vec<u8>)],
        payload_hash: &str,
        date: &str,
        stamp: &str,
    ) -> Result<SignatureDetails, NetError> {
        let names = self.signed_header_names(url, headers);
        let mut canonical_headers = String::new();
        for name in &names {
            let value = if name == "host" && !headers.contains("host") {
                host_header(url)
            } else {
                headers
                    .get_all(name)
                    .map(canonical_header_value)
                    .collect::<Vec<_>>()
                    .join(",")
            };
            canonical_headers.push_str(name);
            canonical_headers.push(':');
            canonical_headers.push_str(&value);
            canonical_headers.push('\n');
        }
        let signed_headers = names.join(";");
        let canonical_request = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            method.as_str(),
            canonical_uri(url.path(), self.double_encode_path),
            canonical_query(query),
            canonical_headers,
            signed_headers,
            payload_hash
        );
        let string_to_sign = format!(
            "{ALGORITHM}\n{stamp}\n{}\n{}",
            self.scope(date),
            sha256_hex(canonical_request.as_bytes())?
        );
        let key = derive_signing_key(
            &self.credentials.secret_access_key,
            date,
            &self.region,
            &self.service,
        )?;
        let signature = hex::encode(hmac_sha256(&key, string_to_sign.as_bytes())?);
        Ok(SignatureDetails {
            canonical_request,
            string_to_sign,
            signed_headers,
            signature,
        })
    }
}

impl RequestSigner for SigV4Signer {
    fn sign(&self, request: &mut SigningRequest<'_>, now: SystemTime) -> Result<(), NetError> {
        let method = request.method();
        let url = request.url().to_string();
        let body = request.body().to_vec();
        self.sign_headers(method, &url, request.headers_mut(), &body, now)?;
        Ok(())
    }
}

/// The SigV4 signing key for `date` (`YYYYMMDD`), `region` and `service`.
///
/// ```
/// // The key-derivation example of the AWS documentation.
/// let key = legalis_net::sigv4::derive_signing_key(
///     "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", "20120215", "us-east-1", "iam")?;
/// assert_eq!(hex::encode(key), "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d");
/// # Ok::<(), legalis_net::NetError>(())
/// ```
///
/// # Errors
///
/// [`NetError::Crypto`] if the MAC cannot be computed.
pub fn derive_signing_key(
    secret_access_key: &str,
    date: &str,
    region: &str,
    service: &str,
) -> Result<[u8; 32], NetError> {
    let k_date = hmac_sha256(
        format!("AWS4{secret_access_key}").as_bytes(),
        date.as_bytes(),
    )?;
    let k_region = hmac_sha256(&k_date, region.as_bytes())?;
    let k_service = hmac_sha256(&k_region, service.as_bytes())?;
    hmac_sha256(&k_service, b"aws4_request")
}

fn payload_hash(mode: PayloadSigning, body: &[u8]) -> Result<String, NetError> {
    match mode {
        PayloadSigning::BodyHash => sha256_hex(body),
        PayloadSigning::Unsigned => Ok(UNSIGNED_PAYLOAD.to_string()),
    }
}

fn parse_url(url: &str) -> Result<reqwest::Url, NetError> {
    let parsed = reqwest::Url::parse(url).map_err(|e| NetError::InvalidUrl {
        url: redact_url(url),
        reason: e.to_string(),
    })?;
    if parsed.host_str().is_none() {
        return Err(NetError::InvalidUrl {
            url: redact_url(url),
            reason: "the URL has no host".to_string(),
        });
    }
    Ok(parsed)
}

/// The `Host` header value an HTTP client sends for `url`: the host, plus
/// the port when it is not the scheme's default.
fn host_header(url: &reqwest::Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}
