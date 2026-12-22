//! The Kubernetes API client.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::config::{KubeConfig, TokenSource};
use super::error::{KubeError, KubeStatus, invalid_response};
use super::types::{PodMetrics, Scale, WorkloadKind, check_name};
use crate::error::NetError;
use crate::http::{Clock, HttpClient, HttpClientOptions, Method, Request, Response, RetryPolicy};
use crate::oidc::form::encode_component;

/// How long a token read from a file is used before the file is read
/// again (client-go reloads projected tokens every minute).
pub const DEFAULT_TOKEN_REFRESH: Duration = Duration::from_secs(60);
/// Default limit per HTTP attempt.
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default response-size limit.
pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

/// Builder for [`KubeClient`].
#[derive(Debug)]
pub struct KubeClientBuilder {
    config: KubeConfig,
    options: HttpClientOptions,
    retry: RetryPolicy,
    clock: Option<Arc<dyn Clock>>,
    attempt_timeout: Duration,
    max_response_bytes: u64,
    token_refresh: Duration,
    follow_redirects: bool,
}

impl KubeClientBuilder {
    /// Follow HTTP redirects (off by default: a redirect would hand the
    /// bearer token to whatever origin the server names).
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }

    /// Base HTTP options (proxy, timeouts, user agent). Whatever they
    /// trust, the client trusts only the configuration's CA bundle.
    pub fn http_options(mut self, options: HttpClientOptions) -> Self {
        self.options = options;
        self
    }

    /// Retry policy for reads; the scale PATCH sets an absolute value and
    /// is retried under the same policy.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// The clock for timeouts and token refresh.
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Limit per HTTP attempt (default [`DEFAULT_ATTEMPT_TIMEOUT`]).
    pub fn attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = timeout;
        self
    }

    /// Response-size limit (default [`DEFAULT_MAX_RESPONSE_BYTES`]).
    pub fn max_response_bytes(mut self, limit: u64) -> Self {
        self.max_response_bytes = limit;
        self
    }

    /// How long a token read from a file is used before re-reading
    /// (default [`DEFAULT_TOKEN_REFRESH`]).
    pub fn token_refresh(mut self, interval: Duration) -> Self {
        self.token_refresh = interval;
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// Everything [`HttpClientOptions::build`] reports, including a CA
    /// bundle that is not valid PEM.
    pub fn build(self) -> Result<KubeClient, NetError> {
        let mut options = self
            .options
            .without_public_roots()
            .add_root_certificates_pem(self.config.ca_pem())?;
        if let Some(identity) = self.config.client_identity() {
            options = options.client_identity(identity.clone());
        }
        // The bearer token and the client certificate go to the configured
        // API server only, unless the caller opted in to redirects.
        if !self.follow_redirects {
            options = options.max_redirects(0);
        }
        let mut builder = HttpClient::builder(options)
            .retry_policy(self.retry)
            .attempt_timeout(self.attempt_timeout)
            .max_response_bytes(self.max_response_bytes);
        if let Some(clock) = self.clock {
            builder = builder.clock(clock);
        }
        Ok(KubeClient {
            http: builder.build()?,
            config: self.config,
            token_refresh: self.token_refresh,
            cached_token: Mutex::new(None),
        })
    }
}

/// A minimal Kubernetes API client: the scale subresource of
/// Deployments and StatefulSets, and pod metrics from `metrics.k8s.io`.
///
/// See the [module documentation](super) for an example.
pub struct KubeClient {
    http: HttpClient,
    config: KubeConfig,
    token_refresh: Duration,
    cached_token: Mutex<Option<(String, Instant)>>,
}

impl fmt::Debug for KubeClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubeClient")
            .field("server", &self.config.server())
            .field("namespace", &self.config.namespace())
            .finish_non_exhaustive()
    }
}

impl KubeClient {
    /// A builder for `config`.
    pub fn builder(config: KubeConfig) -> KubeClientBuilder {
        KubeClientBuilder {
            config,
            options: HttpClientOptions::new(),
            retry: RetryPolicy::new(),
            clock: None,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            token_refresh: DEFAULT_TOKEN_REFRESH,
            follow_redirects: false,
        }
    }

    /// The configuration.
    pub fn config(&self) -> &KubeConfig {
        &self.config
    }

    /// The scale subresource of a workload.
    ///
    /// # Errors
    ///
    /// [`NetError::Kube`]: [`KubeError::InvalidName`] (nothing sent),
    /// [`KubeError::Api`] for a failure `Status` (401, 403, 404, ...),
    /// [`KubeError::InvalidResponse`]; transport errors and timeouts.
    pub async fn scale(
        &self,
        kind: WorkloadKind,
        namespace: &str,
        name: &str,
    ) -> Result<Scale, NetError> {
        let path = scale_path(kind, namespace, name)?;
        let value = self.call(Method::Get, &path, None).await?;
        Scale::from_json(&value)
    }

    /// Set `spec.replicas` through the scale subresource (a JSON merge
    /// patch) and return the updated Scale.
    ///
    /// # Errors
    ///
    /// As [`Self::scale`]; a replica count the server refuses is
    /// [`KubeError::Api`] with code 422.
    pub async fn set_replicas(
        &self,
        kind: WorkloadKind,
        namespace: &str,
        name: &str,
        replicas: u32,
    ) -> Result<Scale, NetError> {
        let path = scale_path(kind, namespace, name)?;
        let patch = json!({"spec": {"replicas": replicas}});
        let value = self
            .call(
                Method::Patch,
                &path,
                Some((
                    serde_json::to_vec(&patch).map_err(|e| invalid_response(e.to_string()))?,
                    "application/merge-patch+json",
                )),
            )
            .await?;
        let scale = Scale::from_json(&value)?;
        if scale.spec_replicas() != replicas {
            return Err(invalid_response(format!(
                "the server answered spec.replicas {} after a patch to {replicas}",
                scale.spec_replicas()
            )));
        }
        Ok(scale)
    }

    /// Metrics of one pod.
    ///
    /// # Errors
    ///
    /// As [`Self::scale`], and [`KubeError::InvalidQuantity`] for a usage
    /// value that cannot be parsed exactly.
    pub async fn pod_metrics(&self, namespace: &str, name: &str) -> Result<PodMetrics, NetError> {
        check_name("namespace", namespace, 63)?;
        check_name("name", name, 253)?;
        let path = format!("/apis/metrics.k8s.io/v1beta1/namespaces/{namespace}/pods/{name}");
        let value = self.call(Method::Get, &path, None).await?;
        PodMetrics::from_json(&value)
    }

    /// Metrics of the pods of `namespace`, optionally filtered by a label
    /// selector (`app=web,tier!=cache`).
    ///
    /// # Errors
    ///
    /// As [`Self::pod_metrics`].
    pub async fn list_pod_metrics(
        &self,
        namespace: &str,
        label_selector: Option<&str>,
    ) -> Result<Vec<PodMetrics>, NetError> {
        check_name("namespace", namespace, 63)?;
        let mut path = format!("/apis/metrics.k8s.io/v1beta1/namespaces/{namespace}/pods");
        if let Some(selector) = label_selector {
            path.push_str("?labelSelector=");
            path.push_str(&encode_component(selector));
        }
        let value = self.call(Method::Get, &path, None).await?;
        if value.get("kind").and_then(Value::as_str) != Some("PodMetricsList") {
            return Err(invalid_response("not a PodMetricsList"));
        }
        value
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid_response("items missing"))?
            .iter()
            .map(PodMetrics::from_json)
            .collect()
    }

    fn lock(&self) -> MutexGuard<'_, Option<(String, Instant)>> {
        self.cached_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The bearer token (`None` with certificate-only authentication); a
    /// file token is re-read after `token_refresh`, or always when `force`
    /// is set.
    fn token(&self, force: bool) -> Result<Option<String>, NetError> {
        let path = match &self.config.token {
            TokenSource::Static(token) => return Ok(Some(token.clone())),
            TokenSource::File(path) => path,
            TokenSource::None => return Ok(None),
        };
        let now = self.http.clock().now();
        if !force
            && let Some((token, read_at)) = self.lock().as_ref()
            && now.saturating_duration_since(*read_at) < self.token_refresh
        {
            return Ok(Some(token.clone()));
        }
        let bytes = std::fs::read(path).map_err(|e| NetError::Io {
            context: "reading the service-account token".to_string(),
            source: e,
        })?;
        let token = String::from_utf8_lossy(&bytes).trim().to_string();
        if token.is_empty() {
            return Err(KubeError::InvalidConfig {
                reason: "the service-account token file is empty".to_string(),
            }
            .into());
        }
        *self.lock() = Some((token.clone(), now));
        Ok(Some(token))
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&(Vec<u8>, &str)>,
        token: Option<&str>,
    ) -> Result<Request, NetError> {
        let url = format!("{}{path}", self.config.server());
        let mut request = Request::new(method, &url)?.header("accept", "application/json")?;
        if let Some(token) = token {
            request = request.bearer_auth(token)?;
        }
        if let Some((bytes, content_type)) = body {
            request = request.body(bytes.clone(), content_type)?.idempotent(true);
        }
        Ok(request)
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<(Vec<u8>, &str)>,
    ) -> Result<Value, NetError> {
        let token = self.token(false)?;
        let mut response = self
            .http
            .send_any_status(self.request(method, path, body.as_ref(), token.as_deref())?)
            .await?;
        if response.status() == 401 && matches!(self.config.token, TokenSource::File(_)) {
            // The token may have rotated since it was cached.
            let fresh = self.token(true)?;
            if fresh != token {
                response = self
                    .http
                    .send_any_status(self.request(method, path, body.as_ref(), fresh.as_deref())?)
                    .await?;
            }
        }
        parse(&response)
    }
}

fn scale_path(kind: WorkloadKind, namespace: &str, name: &str) -> Result<String, NetError> {
    check_name("namespace", namespace, 63)?;
    check_name("name", name, 253)?;
    Ok(format!(
        "/apis/apps/v1/namespaces/{namespace}/{}/{name}/scale",
        kind.resource()
    ))
}

fn parse(response: &Response) -> Result<Value, NetError> {
    if !response.is_success() {
        return Err(KubeError::Api(KubeStatus::from_response(
            response.status(),
            response.body(),
        ))
        .into());
    }
    serde_json::from_slice(response.body()).map_err(|e| invalid_response(format!("not JSON: {e}")))
}
