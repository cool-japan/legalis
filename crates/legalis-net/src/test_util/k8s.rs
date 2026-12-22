//! A mock Kubernetes API server over TLS.
//!
//! [`MockKubeApi`] keeps real state: workloads with a scale subresource
//! (Deployments and StatefulSets) and pod metrics. It checks the bearer
//! token, the merge-patch content type and object existence, answers
//! failures with genuine `Status` objects, and can be told to fail
//! ([`KubeFault`]).
//!
//! ```
//! # fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::k8s::WorkloadKind;
//! use legalis_net::test_util::k8s::MockKubeApi;
//!
//! let api = MockKubeApi::start()?;
//! api.add_workload(WorkloadKind::StatefulSet, "prod", "db", 3);
//! assert_eq!(api.replicas(WorkloadKind::StatefulSet, "prod", "db"), Some(3));
//! # Ok(())
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Value, json};

use super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use super::pki::TestPki;
use crate::error::NetError;
use crate::http::HttpClientOptions;
use crate::k8s::WorkloadKind;
use crate::oidc::form;

/// A failure the mock produces for every request until cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KubeFault {
    /// Answer this status with a `Status` object.
    Status(u16),
    /// Answer `200` with a body that is not JSON.
    MalformedReply,
    /// Answer correctly after this delay.
    Delay(Duration),
}

#[derive(Debug, Clone)]
struct PodEntry {
    labels: BTreeMap<String, String>,
    containers: Vec<(String, String, String)>,
}

#[derive(Debug, Default)]
struct KubeState {
    token: Option<String>,
    client_certificates: bool,
    workloads: BTreeMap<(WorkloadKind, String, String), u32>,
    pods: BTreeMap<(String, String), PodEntry>,
    fault: Option<KubeFault>,
    resource_version: u64,
}

fn lock(state: &Mutex<KubeState>) -> MutexGuard<'_, KubeState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A mock Kubernetes API server on `https://127.0.0.1:<port>`.
pub struct MockKubeApi {
    server: MockHttpServer,
    state: Arc<Mutex<KubeState>>,
}

impl fmt::Debug for MockKubeApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockKubeApi")
            .field("url", &self.url())
            .finish_non_exhaustive()
    }
}

impl MockKubeApi {
    /// Start the server with a run-time CA. Until
    /// [`Self::accept_token`] is called every request is `401`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the server cannot bind.
    pub fn start() -> Result<Self, NetError> {
        Self::start_with_pki(TestPki::generate()?)
    }

    /// Start the server with `pki`: for example
    /// `TestPki::generate()?.require_client_certificates()` for an API
    /// server that requires mutual TLS (see
    /// [`Self::accept_client_certificates`]).
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the server cannot bind, and the errors of
    /// [`TestPki::server_config`].
    pub fn start_with_pki(pki: TestPki) -> Result<Self, NetError> {
        let server = MockHttpServer::start_tls_with(pki, &[b"http/1.1"])?;
        let state = Arc::new(Mutex::new(KubeState::default()));
        for method in ["GET", "PATCH", "PUT", "POST", "DELETE"] {
            let shared = Arc::clone(&state);
            server
                .on_prefix(method, "/")
                .respond_with(move |request| handle(&shared, request));
        }
        Ok(Self { server, state })
    }

    /// The base URL (`https://127.0.0.1:<port>`).
    pub fn url(&self) -> String {
        self.server.base_url()
    }

    /// The host the server listens on.
    pub fn host(&self) -> String {
        self.server.addr().ip().to_string()
    }

    /// The port the server listens on.
    pub fn port(&self) -> u16 {
        self.server.addr().port()
    }

    /// The PEM of the CA that issued the server certificate.
    pub fn ca_pem(&self) -> String {
        self.server
            .pki()
            .map(|pki| pki.ca_pem().to_string())
            .unwrap_or_default()
    }

    /// Client options trusting only the mock's CA (proxies off).
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// The run-time PKI: issue client certificates with
    /// [`TestPki::client_certificate`].
    pub fn pki(&self) -> Option<&TestPki> {
        self.server.pki()
    }

    /// Authenticate requests by their verified client certificate (no
    /// bearer token needed) from now on. Only meaningful when the PKI
    /// requires client certificates.
    pub fn accept_client_certificates(&self) {
        lock(&self.state).client_certificates = true;
    }

    /// Accept `token` (and no other) from now on.
    pub fn accept_token(&self, token: &str) {
        lock(&self.state).token = Some(token.to_string());
    }

    /// Create or replace a workload with `replicas` replicas and the
    /// selector `app=<name>`.
    pub fn add_workload(&self, kind: WorkloadKind, namespace: &str, name: &str, replicas: u32) {
        lock(&self.state)
            .workloads
            .insert((kind, namespace.to_string(), name.to_string()), replicas);
    }

    /// The current replicas of a workload.
    pub fn replicas(&self, kind: WorkloadKind, namespace: &str, name: &str) -> Option<u32> {
        lock(&self.state)
            .workloads
            .get(&(kind, namespace.to_string(), name.to_string()))
            .copied()
    }

    /// Publish metrics for a pod: labels, and `(container, cpu, memory)`
    /// quantities as the metrics server would print them.
    pub fn add_pod_metrics(
        &self,
        namespace: &str,
        name: &str,
        labels: &[(&str, &str)],
        containers: &[(&str, &str, &str)],
    ) {
        lock(&self.state).pods.insert(
            (namespace.to_string(), name.to_string()),
            PodEntry {
                labels: labels
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
                containers: containers
                    .iter()
                    .map(|(n, c, m)| ((*n).to_string(), (*c).to_string(), (*m).to_string()))
                    .collect(),
            },
        );
    }

    /// Fail every request as described until [`Self::clear_fault`].
    pub fn set_fault(&self, fault: KubeFault) {
        lock(&self.state).fault = Some(fault);
    }

    /// Answer normally again.
    pub fn clear_fault(&self) {
        lock(&self.state).fault = None;
    }

    /// Every request received.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }
}

fn status(code: u16, reason: &str, message: &str) -> MockResponse {
    MockResponse::json(
        code,
        &json!({
            "kind": "Status",
            "apiVersion": "v1",
            "metadata": {},
            "status": "Failure",
            "message": message,
            "reason": reason,
            "code": code,
        }),
    )
}

fn handle(state: &Mutex<KubeState>, request: &RecordedRequest) -> MockResponse {
    let mut state = lock(state);
    let delay = match state.fault {
        Some(KubeFault::Status(code)) => {
            return status(code, "InternalError", "injected failure");
        }
        Some(KubeFault::MalformedReply) => {
            return MockResponse::new(200)
                .header("content-type", "application/json")
                .body("{\"kind\": \"Scale\", ");
        }
        Some(KubeFault::Delay(delay)) => delay,
        None => Duration::ZERO,
    };
    let presented = request
        .header("authorization")
        .and_then(|h| h.strip_prefix("Bearer "));
    let by_certificate = state.client_certificates && request.client_certificate().is_some();
    if !by_certificate && (presented.is_none() || presented != state.token.as_deref()) {
        return status(401, "Unauthorized", "Unauthorized");
    }
    let segments: Vec<&str> = request.path().trim_matches('/').split('/').collect();
    let response = match segments.as_slice() {
        [
            "apis",
            "apps",
            "v1",
            "namespaces",
            ns,
            resource,
            name,
            "scale",
        ] => {
            let kind = match *resource {
                "deployments" => WorkloadKind::Deployment,
                "statefulsets" => WorkloadKind::StatefulSet,
                _ => return status(404, "NotFound", "the server could not find the resource"),
            };
            scale(&mut state, request, kind, ns, name)
        }
        [
            "apis",
            "metrics.k8s.io",
            "v1beta1",
            "namespaces",
            ns,
            "pods",
        ] if request.method() == "GET" => {
            let selector: Vec<(String, String)> = request
                .query()
                .map(form::decode)
                .unwrap_or_default()
                .into_iter()
                .filter(|(k, _)| k == "labelSelector")
                .flat_map(|(_, v)| {
                    v.split(',')
                        .filter_map(|term| {
                            term.split_once('=')
                                .map(|(k, v)| (k.to_string(), v.to_string()))
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
            let items: Vec<Value> = state
                .pods
                .iter()
                .filter(|((pod_ns, _), entry)| {
                    pod_ns == ns && selector.iter().all(|(k, v)| entry.labels.get(k) == Some(v))
                })
                .map(|((pod_ns, name), entry)| pod_json(pod_ns, name, entry))
                .collect();
            MockResponse::json(
                200,
                &json!({"kind": "PodMetricsList", "apiVersion": "metrics.k8s.io/v1beta1",
                        "metadata": {}, "items": items}),
            )
        }
        [
            "apis",
            "metrics.k8s.io",
            "v1beta1",
            "namespaces",
            ns,
            "pods",
            name,
        ] if request.method() == "GET" => {
            match state.pods.get(&((*ns).to_string(), (*name).to_string())) {
                Some(entry) => MockResponse::json(200, &pod_json(ns, name, entry)),
                None => status(
                    404,
                    "NotFound",
                    &format!("podmetrics.metrics.k8s.io \"{name}\" not found"),
                ),
            }
        }
        _ => status(
            404,
            "NotFound",
            "the server could not find the requested resource",
        ),
    };
    response.delay(delay)
}

fn pod_json(namespace: &str, name: &str, entry: &PodEntry) -> Value {
    let containers: Vec<Value> = entry
        .containers
        .iter()
        .map(|(n, cpu, memory)| json!({"name": n, "usage": {"cpu": cpu, "memory": memory}}))
        .collect();
    json!({
        "kind": "PodMetrics",
        "apiVersion": "metrics.k8s.io/v1beta1",
        "metadata": {"name": name, "namespace": namespace, "labels": entry.labels},
        "timestamp": "2026-01-01T00:00:00Z",
        "window": "30s",
        "containers": containers,
    })
}

fn scale(
    state: &mut KubeState,
    request: &RecordedRequest,
    kind: WorkloadKind,
    namespace: &str,
    name: &str,
) -> MockResponse {
    let key = (kind, namespace.to_string(), name.to_string());
    let resource = kind.resource();
    let Some(current) = state.workloads.get(&key).copied() else {
        return status(
            404,
            "NotFound",
            &format!("{resource}.apps \"{name}\" not found"),
        );
    };
    let replicas = match request.method() {
        "GET" => current,
        "PATCH" => {
            if request.header("content-type") != Some("application/merge-patch+json") {
                return status(415, "UnsupportedMediaType", "unsupported patch type");
            }
            let patch: Value = match serde_json::from_slice(request.body()) {
                Ok(value) => value,
                Err(_) => return status(400, "BadRequest", "invalid JSON patch"),
            };
            let Some(value) = patch.get("spec").and_then(|s| s.get("replicas")) else {
                return status(422, "Invalid", "spec.replicas: Required value");
            };
            match value.as_u64().and_then(|n| u32::try_from(n).ok()) {
                Some(n) if i32::try_from(n).is_ok() => {
                    state.workloads.insert(key, n);
                    state.resource_version += 1;
                    n
                }
                _ => {
                    return status(
                        422,
                        "Invalid",
                        "spec.replicas: Invalid value: must be greater than or equal to 0",
                    );
                }
            }
        }
        _ => return status(405, "MethodNotAllowed", "method not allowed"),
    };
    MockResponse::json(
        200,
        &json!({
            "kind": "Scale",
            "apiVersion": "autoscaling/v1",
            "metadata": {
                "name": name,
                "namespace": namespace,
                "resourceVersion": state.resource_version.to_string(),
            },
            "spec": {"replicas": replicas},
            "status": {"replicas": current, "selector": format!("app={name}")},
        }),
    )
}
