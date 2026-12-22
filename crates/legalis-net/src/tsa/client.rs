//! The RFC 3161 HTTP client (RFC 3161 section 3.4).

use std::fmt;
use std::sync::Arc;

use crate::HttpClientOptions;
use crate::error::NetError;
use crate::http::{HttpClient, OsRandom, RandomSource, Request};
use crate::redact::redact_url;

use super::hash::{HashAlgorithm, MessageImprint};
use super::request::{TimeStampRequest, TimeStampResponse};
use super::token::{MAX_TOKEN_SIZE, TimeStampToken};
use super::verify::TimeStampVerifier;

/// Media type of a time-stamp request.
pub const QUERY_CONTENT_TYPE: &str = "application/timestamp-query";
/// Media type of a time-stamp response.
pub const REPLY_CONTENT_TYPE: &str = "application/timestamp-reply";

/// Builder for [`TsaClient`].
#[derive(Clone)]
pub struct TsaClientBuilder {
    url: String,
    verifier: Option<TimeStampVerifier>,
    http: Option<HttpClient>,
    hash: HashAlgorithm,
    policy: Option<String>,
    cert_req: bool,
    random: Arc<dyn RandomSource>,
    headers: Vec<(String, String)>,
    follow_redirects: bool,
}

impl fmt::Debug for TsaClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TsaClientBuilder")
            .field("url", &redact_url(&self.url))
            .field("verifier", &self.verifier)
            .field("hash", &self.hash)
            .field("policy", &self.policy)
            .field("headers", &self.headers.len())
            .finish_non_exhaustive()
    }
}

impl TsaClientBuilder {
    /// The verifier every response is checked with (required: a token is
    /// never returned unverified).
    pub fn verifier(mut self, verifier: TimeStampVerifier) -> Self {
        self.verifier = Some(verifier);
        self
    }

    /// The HTTP client (default: [`HttpClient`] with default options:
    /// Mozilla roots, retries for idempotent requests). Redirects are not
    /// followed even if `client` would follow them (a redirect would send
    /// the request and its authentication headers to another origin);
    /// [`Self::follow_redirects`] opts in.
    pub fn http_client(mut self, client: HttpClient) -> Self {
        self.http = Some(client);
        self
    }

    /// Follow redirects as the HTTP client is configured to (off by
    /// default; the default client follows up to
    /// [`crate::DEFAULT_MAX_REDIRECTS`] with the opt-in).
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }

    /// The imprint hash for [`TsaClient::timestamp`] (default SHA-256).
    pub fn hash_algorithm(mut self, algorithm: HashAlgorithm) -> Self {
        self.hash = algorithm;
        self
    }

    /// Request tokens under this TSA policy (dotted OID); a token with
    /// another policy is rejected.
    pub fn policy(mut self, oid: impl Into<String>) -> Self {
        self.policy = Some(oid.into());
        self
    }

    /// Whether to ask the TSA to include its certificate (default true;
    /// without it the verifier needs the TSA certificate configured).
    pub fn cert_req(mut self, cert_req: bool) -> Self {
        self.cert_req = cert_req;
        self
    }

    /// The source of request nonces (default: the operating system's
    /// CSPRNG). Inject a scripted source only in tests.
    pub fn random_source(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// An extra request header, for TSAs that require authentication
    /// (`Authorization`, ...). Sensitive values are redacted in logs and
    /// errors by the HTTP layer.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without a URL or a verifier;
    /// [`NetError::InvalidUrl`], [`NetError::InvalidHeader`],
    /// [`NetError::InvalidRequest`] (policy); HTTP client construction
    /// errors.
    pub fn build(self) -> Result<TsaClient, NetError> {
        if self.url.trim().is_empty() {
            return Err(NetError::not_configured("time-stamp authority URL"));
        }
        let verifier = self
            .verifier
            .ok_or_else(|| NetError::not_configured("time-stamp verifier (trust anchors)"))?;
        // Validate URL, headers and policy now rather than on first use.
        let mut probe = Request::post(&self.url)?;
        for (name, value) in &self.headers {
            probe = probe.header(name, value)?;
        }
        if let Some(policy) = &self.policy {
            TimeStampRequest::new(MessageImprint::from_digest(
                HashAlgorithm::Sha256,
                &[0; 32],
            )?)
            .with_policy(policy)?;
        }
        // A time-stamp request goes to the configured authority only,
        // unless the caller opted in to redirects.
        let http = match (self.http, self.follow_redirects) {
            (Some(http), true) => http,
            (Some(http), false) => http.without_redirects()?,
            (None, true) => HttpClient::new(&HttpClientOptions::new())?,
            (None, false) => HttpClient::new(&HttpClientOptions::new().max_redirects(0))?,
        };
        Ok(TsaClient {
            inner: Arc::new(Inner {
                url: self.url,
                verifier,
                http,
                hash: self.hash,
                policy: self.policy,
                cert_req: self.cert_req,
                random: self.random,
                headers: self.headers,
            }),
        })
    }
}

struct Inner {
    url: String,
    verifier: TimeStampVerifier,
    http: HttpClient,
    hash: HashAlgorithm,
    policy: Option<String>,
    cert_req: bool,
    random: Arc<dyn RandomSource>,
    headers: Vec<(String, String)>,
}

/// An RFC 3161 time-stamp client over HTTP(S).
///
/// Each call builds a `TimeStampReq` with a fresh 64-bit nonce from the
/// CSPRNG, POSTs it as `application/timestamp-query` through the
/// resilient [`HttpClient`] (retried on transient failures: a time-stamp
/// request has no side effect besides issuing a token, and a token for a
/// superseded attempt is useless without its nonce), and **verifies** the
/// response with the configured [`TimeStampVerifier`] before returning the
/// token: status granted, imprint, nonce and policy as requested, the CMS
/// signature, the signer's time-stamping certificate and chain, and
/// `genTime` within the tolerance.
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use legalis_net::tsa::{HashAlgorithm, MessageImprint};
/// use legalis_net::test_util::tsa::MockTsa;
///
/// let tsa = MockTsa::start()?;
/// let client = tsa.client_builder()?.build()?;
/// let token = client.timestamp(b"audit record 42").await?;
///
/// // Store token.as_der(); later, prove the record existed at gen_time:
/// let stored = legalis_net::tsa::TimeStampToken::from_der(token.as_der())?;
/// let verified = stored.verify_data(&tsa.verifier_builder().build()?, b"audit record 42")?;
/// assert_eq!(verified.gen_time(), token.gen_time());
/// assert!(stored.verify_data(&tsa.verifier_builder().build()?, b"tampered").is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct TsaClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for TsaClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TsaClient")
            .field("url", &redact_url(&self.inner.url))
            .field("hash", &self.inner.hash)
            .field("policy", &self.inner.policy)
            .field("verifier", &self.inner.verifier)
            .finish_non_exhaustive()
    }
}

impl TsaClient {
    /// Start configuring a client for the TSA at `url`.
    pub fn builder(url: impl Into<String>) -> TsaClientBuilder {
        TsaClientBuilder {
            url: url.into(),
            verifier: None,
            http: None,
            hash: HashAlgorithm::Sha256,
            policy: None,
            cert_req: true,
            random: Arc::new(OsRandom),
            headers: Vec::new(),
            follow_redirects: false,
        }
    }

    /// Time-stamp `data` (hashed with the configured algorithm).
    ///
    /// # Errors
    ///
    /// As [`Self::timestamp_imprint`].
    pub async fn timestamp(&self, data: &[u8]) -> Result<TimeStampToken, NetError> {
        let imprint = MessageImprint::of(self.inner.hash, data)?;
        self.timestamp_imprint(imprint).await
    }

    /// Time-stamp a digest computed elsewhere.
    ///
    /// # Errors
    ///
    /// HTTP errors ([`NetError::Status`], [`NetError::Transport`],
    /// [`NetError::Timeout`], [`NetError::RetryExhausted`]);
    /// [`NetError::Protocol`] for a reply that is not
    /// `application/timestamp-reply`; [`NetError::Crypto`] if no nonce
    /// could be drawn; every [`super::TsaError`] (inside [`NetError::Tsa`]):
    /// [`super::TsaError::Rejected`] for a refusal, and the verification
    /// failures.
    pub async fn timestamp_imprint(
        &self,
        imprint: MessageImprint,
    ) -> Result<TimeStampToken, NetError> {
        let inner = &self.inner;
        let mut request = TimeStampRequest::new(imprint.clone())
            .with_cert_req(inner.cert_req)
            .with_random_nonce(inner.random.as_ref())?;
        if let Some(policy) = &inner.policy {
            request = request.with_policy(policy)?;
        }
        let mut http_request = Request::post(&inner.url)?
            .body(request.to_der(), QUERY_CONTENT_TYPE)?
            .header("accept", REPLY_CONTENT_TYPE)?
            .idempotent(true)
            .max_response_bytes(u64::try_from(MAX_TOKEN_SIZE).unwrap_or(u64::MAX) + 64 * 1024);
        for (name, value) in &inner.headers {
            http_request = http_request.header(name, value)?;
        }
        let response = inner.http.send(http_request).await?;
        let content_type = response.header("content-type").unwrap_or_default();
        let media_type = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if media_type != REPLY_CONTENT_TYPE {
            return Err(NetError::protocol(format!(
                "the time-stamp authority answered with content type {:?}, not {REPLY_CONTENT_TYPE}",
                content_type.chars().take(64).collect::<String>()
            )));
        }
        let token = TimeStampResponse::from_der(response.body())?.into_token()?;
        let verified = inner.verifier.verify_token(
            &token,
            &imprint,
            request.nonce(),
            inner.policy.as_deref(),
            true,
        )?;
        tracing::debug!(
            url = %redact_url(&inner.url),
            serial = %hex::encode(verified.serial_number()),
            policy = verified.policy(),
            "obtained and verified an RFC 3161 time-stamp token"
        );
        Ok(token)
    }
}
