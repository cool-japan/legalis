//! The Consul HTTP API client.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use zeroize::Zeroizing;

use super::error::ConsulError;
use super::types::{
    CheckStatus, Consistency, QueryMeta, QueryOptions, QueryResult, ServiceEntry,
    ServiceRegistration, check_text, parse_catalog_service, parse_catalog_services, parse_health,
    parse_meta,
};
use crate::error::NetError;
use crate::http::{HttpClient, HttpClientOptions, Method, Request, Response, RetryPolicy};
use crate::tls::TlsOptions;

/// The default limit of one answer.
pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
/// The default timeout of a non-blocking request.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Extra time allowed beyond `wait + wait / 16` for a blocking query.
const BLOCKING_MARGIN: Duration = Duration::from_secs(10);

/// Builder of a [`ConsulClient`].
pub struct ConsulClientBuilder {
    address: String,
    token: Option<Zeroizing<String>>,
    datacenter: Option<String>,
    namespace: Option<String>,
    allow_http: bool,
    options: Option<HttpClientOptions>,
    http: Option<HttpClient>,
    retry: RetryPolicy,
    timeout: Duration,
    max_response: u64,
}

impl fmt::Debug for ConsulClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsulClientBuilder")
            .field("address", &self.address)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("datacenter", &self.datacenter)
            .finish_non_exhaustive()
    }
}

impl ConsulClientBuilder {
    /// The ACL token, sent as `X-Consul-Token` (never logged).
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(Zeroizing::new(token.into()));
        self
    }

    /// The default datacenter of reads and registrations (`dc`).
    pub fn datacenter(mut self, datacenter: impl Into<String>) -> Self {
        self.datacenter = Some(datacenter.into());
        self
    }

    /// The namespace (`ns`, Consul Enterprise).
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }

    /// Allow an `http://` address (an agent on a loopback address; the ACL
    /// token then travels in clear text).
    pub fn allow_plain_http(mut self, allow: bool) -> Self {
        self.allow_http = allow;
        self
    }

    /// TLS settings: trusted roots for the agent's certificate and a client
    /// certificate (`verify_incoming`). Builds the HTTP client from
    /// [`HttpClientOptions::new`] with these settings.
    pub fn tls_options(mut self, tls: TlsOptions) -> Self {
        self.options = Some(HttpClientOptions::new().tls_options(tls));
        self
    }

    /// HTTP client options (TLS, proxies, connect timeout). The client is
    /// built without a whole-request timeout so blocking queries can wait;
    /// every request gets its own deadline instead.
    pub fn http_options(mut self, options: HttpClientOptions) -> Self {
        self.options = Some(options);
        self
    }

    /// A ready HTTP client (for an injected clock). Its whole-request
    /// timeout, if it has one, also caps blocking queries: build it with
    /// [`HttpClientOptions::no_timeout`]. Redirects are never followed.
    pub fn http_client(mut self, http: HttpClient) -> Self {
        self.http = Some(http);
        self
    }

    /// How reads and idempotent writes are retried after connection
    /// failures and 429 / 5xx answers. Check-and-set writes are never
    /// retried.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// The timeout of a non-blocking request (default 30 s).
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.max(Duration::from_millis(1));
        self
    }

    /// The largest answer accepted (default 16 MiB).
    pub fn max_response_bytes(mut self, limit: u64) -> Self {
        self.max_response = limit.max(1024);
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty address;
    /// [`ConsulError::InvalidRequest`] for an address that is not a bare
    /// `https` origin (or `http` with [`Self::allow_plain_http`]), or a
    /// malformed token, datacenter or namespace; HTTP client errors.
    pub fn build(self) -> Result<ConsulClient, NetError> {
        if self.address.is_empty() {
            return Err(NetError::not_configured("Consul address"));
        }
        let url = reqwest::Url::parse(&self.address)
            .map_err(|e| ConsulError::invalid(format!("the address: {e}")))?;
        match url.scheme() {
            "https" => {}
            "http" if self.allow_http => {}
            _ => {
                return Err(ConsulError::invalid(
                    "the address must be https (or http with allow_plain_http)",
                ));
            }
        }
        if url.path() != "/" || url.query().is_some() || url.host_str().is_none() {
            return Err(ConsulError::invalid("the address must be a bare origin"));
        }
        if let Some(token) = &self.token
            && (token.is_empty()
                || token.len() > 1024
                || !token.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(ConsulError::invalid(
                "the ACL token must be 1 to 1024 visible ASCII characters",
            ));
        }
        for value in [&self.datacenter, &self.namespace].into_iter().flatten() {
            check_text("datacenter or namespace", value).map_err(ConsulError::invalid)?;
        }
        let http = match (self.http, self.options) {
            (Some(http), _) => http.without_redirects()?,
            (None, options) => {
                let options = options.unwrap_or_default().no_timeout().max_redirects(0);
                HttpClient::new(&options)?
            }
        };
        Ok(ConsulClient {
            inner: Arc::new(Inner {
                http,
                base: self.address,
                token: self.token,
                datacenter: self.datacenter,
                namespace: self.namespace,
                retry: self.retry,
                timeout: self.timeout,
                max_response: self.max_response,
            }),
        })
    }
}

struct Inner {
    http: HttpClient,
    base: String,
    token: Option<Zeroizing<String>>,
    datacenter: Option<String>,
    namespace: Option<String>,
    retry: RetryPolicy,
    timeout: Duration,
    max_response: u64,
}

/// A Consul agent HTTP API client: health-filtered discovery with blocking
/// queries and watches, the catalog, agent service registration and TTL
/// checks, and the KV store with check-and-set.
#[derive(Clone)]
pub struct ConsulClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for ConsulClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsulClient")
            .field("address", &self.inner.base)
            .field("datacenter", &self.inner.datacenter)
            .field("token", &self.inner.token.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

/// Percent-encodes a path segment; `keep_slash` keeps `/` for KV keys.
pub(crate) fn encode_path(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            b'/' if keep_slash => out.push('/'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// What a request does to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retry {
    /// Reads and idempotent writes.
    Safe,
    /// Check-and-set writes: a lost answer cannot be retried.
    Never,
}

impl ConsulClient {
    /// A builder for the agent address (`https://127.0.0.1:8501`, or
    /// `http://127.0.0.1:8500` with
    /// [`ConsulClientBuilder::allow_plain_http`]).
    pub fn builder(address: impl Into<String>) -> ConsulClientBuilder {
        ConsulClientBuilder {
            address: address.into().trim_end_matches('/').to_string(),
            token: None,
            datacenter: None,
            namespace: None,
            allow_http: false,
            options: None,
            http: None,
            retry: RetryPolicy::new(),
            timeout: DEFAULT_REQUEST_TIMEOUT,
            max_response: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }

    /// The agent address.
    pub fn address(&self) -> &str {
        &self.inner.base
    }

    pub(crate) fn http(&self) -> &HttpClient {
        &self.inner.http
    }

    /// The query string for `options` plus `extra` pairs.
    pub(crate) fn query(&self, options: Option<&QueryOptions>, extra: &[(&str, String)]) -> String {
        let mut pairs: Vec<(String, String)> = Vec::new();
        let dc = options
            .and_then(|o| o.datacenter.clone())
            .or_else(|| self.inner.datacenter.clone());
        if let Some(dc) = dc {
            pairs.push(("dc".into(), dc));
        }
        if let Some(ns) = &self.inner.namespace {
            pairs.push(("ns".into(), ns.clone()));
        }
        if let Some(options) = options {
            if let (Some(index), Some(wait)) = (options.index, options.wait)
                && index > 0
            {
                pairs.push(("index".into(), index.to_string()));
                pairs.push(("wait".into(), format!("{}ms", wait.as_millis().max(1))));
            }
            match options.consistency {
                Consistency::Consistent => pairs.push(("consistent".into(), String::new())),
                Consistency::Stale => pairs.push(("stale".into(), String::new())),
                _ => {}
            }
        }
        for (k, v) in extra {
            pairs.push(((*k).to_string(), v.clone()));
        }
        if pairs.is_empty() {
            return String::new();
        }
        let text = pairs
            .iter()
            .map(|(k, v)| {
                if v.is_empty() {
                    crate::oidc::form::encode_component(k)
                } else {
                    format!(
                        "{}={}",
                        crate::oidc::form::encode_component(k),
                        crate::oidc::form::encode_component(v)
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("&");
        format!("?{text}")
    }

    /// One request; returns the answer whatever its status after the
    /// retry policy, and maps errors.
    pub(crate) async fn request(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<Vec<u8>>,
        retry: Retry,
        blocking_wait: Option<Duration>,
        what: &str,
    ) -> Result<Response, NetError> {
        let inner = &self.inner;
        let url = format!("{}{path_and_query}", inner.base);
        let mut request = Request::new(method, &url)?.header("accept", "application/json")?;
        if let Some(token) = &inner.token {
            request = request.header("x-consul-token", token)?;
        }
        if let Some(body) = body {
            request = request.body(body, "application/json")?;
        }
        let timeout = match blocking_wait {
            Some(wait) => wait + wait / 16 + BLOCKING_MARGIN,
            None => inner.timeout,
        };
        let policy = match retry {
            Retry::Safe => inner.retry.clone(),
            Retry::Never => RetryPolicy::no_retries(),
        };
        let request = request
            .idempotent(retry == Retry::Safe)
            .retry_policy(policy)
            .attempt_timeout(timeout)
            .total_timeout(
                timeout.saturating_mul(inner.retry.max_attempts_value().max(1)) + timeout,
            )
            .max_response_bytes(inner.max_response);
        let response = inner.http.send_any_status(request).await?;
        let status = response.status();
        if (200..300).contains(&status) {
            return Ok(response);
        }
        let message: String = String::from_utf8_lossy(response.body())
            .trim()
            .chars()
            .take(512)
            .collect();
        Err(match status {
            403 => ConsulError::AccessDenied { message },
            404 => ConsulError::NotFound {
                what: what.to_string(),
            },
            _ => ConsulError::Status { status, message },
        }
        .into())
    }

    pub(crate) fn meta(response: &Response) -> Result<QueryMeta, NetError> {
        parse_meta(
            response.header("x-consul-index"),
            response.header("x-consul-knownleader"),
            response.header("x-consul-lastcontact"),
        )
        .map_err(ConsulError::malformed)
    }

    /// Instances of `service` from the health endpoint. `passing_only`
    /// filters to instances whose checks all pass; `tags` keeps instances
    /// carrying every given tag. With [`QueryOptions::blocking`] the call
    /// waits for a change.
    ///
    /// # Errors
    ///
    /// [`ConsulError::AccessDenied`] without `service:read`;
    /// [`ConsulError::MalformedResponse`]; transport errors.
    pub async fn health_service(
        &self,
        service: &str,
        passing_only: bool,
        tags: &[&str],
        options: &QueryOptions,
    ) -> Result<QueryResult<Vec<ServiceEntry>>, NetError> {
        check_text("service name", service).map_err(ConsulError::invalid)?;
        let mut extra: Vec<(&str, String)> = Vec::new();
        if passing_only {
            extra.push(("passing", String::new()));
        }
        for tag in tags {
            check_text("tag", tag).map_err(ConsulError::invalid)?;
            extra.push(("tag", (*tag).to_string()));
        }
        let path = format!(
            "/v1/health/service/{}{}",
            encode_path(service, false),
            self.query(Some(options), &extra)
        );
        let response = self
            .request(
                Method::Get,
                &path,
                None,
                Retry::Safe,
                blocking(options),
                "service",
            )
            .await?;
        let meta = Self::meta(&response)?;
        let value = parse_health(response.body()).map_err(ConsulError::malformed)?;
        Ok(QueryResult { value, meta })
    }

    /// Every service name in the catalog with its tags.
    ///
    /// # Errors
    ///
    /// As for [`Self::health_service`].
    pub async fn catalog_services(
        &self,
        options: &QueryOptions,
    ) -> Result<QueryResult<std::collections::BTreeMap<String, Vec<String>>>, NetError> {
        let path = format!("/v1/catalog/services{}", self.query(Some(options), &[]));
        let response = self
            .request(
                Method::Get,
                &path,
                None,
                Retry::Safe,
                blocking(options),
                "catalog",
            )
            .await?;
        let meta = Self::meta(&response)?;
        let value = parse_catalog_services(response.body()).map_err(ConsulError::malformed)?;
        Ok(QueryResult { value, meta })
    }

    /// The catalog's instances of `service`, whatever their health (the
    /// entries carry no checks).
    ///
    /// # Errors
    ///
    /// As for [`Self::health_service`].
    pub async fn catalog_service(
        &self,
        service: &str,
        options: &QueryOptions,
    ) -> Result<QueryResult<Vec<ServiceEntry>>, NetError> {
        check_text("service name", service).map_err(ConsulError::invalid)?;
        let path = format!(
            "/v1/catalog/service/{}{}",
            encode_path(service, false),
            self.query(Some(options), &[])
        );
        let response = self
            .request(
                Method::Get,
                &path,
                None,
                Retry::Safe,
                blocking(options),
                "service",
            )
            .await?;
        let meta = Self::meta(&response)?;
        let value = parse_catalog_service(response.body()).map_err(ConsulError::malformed)?;
        Ok(QueryResult { value, meta })
    }

    /// Register a service instance (and its checks) with the agent;
    /// registering the same id again replaces it.
    ///
    /// # Errors
    ///
    /// [`ConsulError::InvalidRequest`] for invalid fields;
    /// [`ConsulError::AccessDenied`] without `service:write`; other
    /// refusals.
    pub async fn register_service(
        &self,
        registration: &ServiceRegistration,
    ) -> Result<(), NetError> {
        let body = registration.to_json().map_err(ConsulError::invalid)?;
        let bytes = serde_json::to_vec(&body).map_err(|e| ConsulError::invalid(e.to_string()))?;
        let path = format!(
            "/v1/agent/service/register{}",
            self.query(None, &[("replace-existing-checks", "true".to_string())])
        );
        self.request(Method::Put, &path, Some(bytes), Retry::Safe, None, "agent")
            .await?;
        Ok(())
    }

    /// Deregister a service instance from the agent.
    ///
    /// # Errors
    ///
    /// [`ConsulError::NotFound`] for an unknown id; other refusals.
    pub async fn deregister_service(&self, service_id: &str) -> Result<(), NetError> {
        check_text("service id", service_id).map_err(ConsulError::invalid)?;
        let path = format!(
            "/v1/agent/service/deregister/{}{}",
            encode_path(service_id, false),
            self.query(None, &[])
        );
        self.request(
            Method::Put,
            &path,
            None,
            Retry::Safe,
            None,
            "service instance",
        )
        .await?;
        Ok(())
    }

    /// Report the status of a TTL check (`/v1/agent/check/update`).
    ///
    /// # Errors
    ///
    /// [`ConsulError::InvalidRequest`] for `maintenance` or an unknown
    /// status; [`ConsulError::NotFound`] or [`ConsulError::Status`] for an
    /// unknown or non-TTL check.
    pub async fn update_ttl_check(
        &self,
        check_id: &str,
        status: &CheckStatus,
        output: &str,
    ) -> Result<(), NetError> {
        check_text("check id", check_id).map_err(ConsulError::invalid)?;
        if !matches!(
            status,
            CheckStatus::Passing | CheckStatus::Warning | CheckStatus::Critical
        ) {
            return Err(ConsulError::invalid(
                "a TTL check is passing, warning or critical",
            ));
        }
        if output.len() > 4096 {
            return Err(ConsulError::invalid("the output is longer than 4096 bytes"));
        }
        let body = serde_json::json!({ "Status": status.as_str(), "Output": output });
        let bytes = serde_json::to_vec(&body).map_err(|e| ConsulError::invalid(e.to_string()))?;
        let path = format!(
            "/v1/agent/check/update/{}{}",
            encode_path(check_id, false),
            self.query(None, &[])
        );
        self.request(Method::Put, &path, Some(bytes), Retry::Safe, None, "check")
            .await?;
        Ok(())
    }
}

/// The blocking wait of `options`, if it blocks.
pub(crate) fn blocking(options: &QueryOptions) -> Option<Duration> {
    match (options.index, options.wait) {
        (Some(index), Some(wait)) if index > 0 => Some(wait),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn builder_refuses_bad_configuration() {
        assert!(matches!(ConsulClient::builder("").build(), Err(ref e) if e.is_not_configured()));
        for (address, allow) in [
            ("http://127.0.0.1:8500", false),
            ("ftp://127.0.0.1", true),
            ("https://consul.example/v1", false),
        ] {
            let err = ConsulClient::builder(address)
                .allow_plain_http(allow)
                .build();
            assert!(matches!(err, Err(NetError::Consul(_))), "{address}");
        }
        let err = ConsulClient::builder("https://consul.example")
            .token("a b")
            .build();
        assert!(matches!(err, Err(NetError::Consul(_))));
        let client = ConsulClient::builder("https://consul.example")
            .token("secret-token")
            .build();
        assert!(matches!(&client, Ok(c) if !format!("{c:?}").contains("secret-token")));
    }

    #[test]
    fn queries_carry_options() -> Result<(), NetError> {
        let client = ConsulClient::builder("https://consul.example")
            .datacenter("dc1")
            .build()?;
        let q = client.query(
            Some(
                &QueryOptions::new()
                    .blocking(7, Duration::from_secs(30))
                    .consistency(Consistency::Stale),
            ),
            &[("tag", "v 1".into())],
        );
        assert_eq!(q, "?dc=dc1&index=7&wait=30000ms&stale&tag=v+1");
        assert_eq!(
            client.query(
                Some(&QueryOptions::new().blocking(0, Duration::from_secs(5))),
                &[]
            ),
            "?dc=dc1"
        );
        Ok(())
    }

    proptest! {
        #[test]
        fn path_encoding_is_reversible(text in ".{0,64}") {
            let encoded = encode_path(&text, true);
            prop_assert!(!encoded.contains(['?', '#', ' ', '+', '&']));
            prop_assert_eq!(crate::oidc::form::decode_component(&encoded), text);
        }
    }
}
