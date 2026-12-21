//! A minimal Kubernetes API client.
//!
//! * Configuration from the in-cluster service account
//!   ([`KubeConfig::in_cluster`], with injectable paths and environment in
//!   [`KubeConfig::in_cluster_with`]) or explicitly
//!   ([`KubeConfig::explicit`]: server, bearer token, CA bundle). The CA
//!   bundle is the only trust anchor.
//! * The bearer token from the service-account file is re-read after
//!   [`DEFAULT_TOKEN_REFRESH`] and whenever the server answers `401`, so a
//!   rotated (projected) token is picked up.
//! * Get and set the scale subresource of Deployments and StatefulSets
//!   (`PATCH` with `application/merge-patch+json`).
//! * Pod metrics from `metrics.k8s.io/v1beta1`, with exact integer
//!   parsing of CPU (`250m`, `123456n`) and memory (`4Gi`, `1G`)
//!   quantities.
//! * Failures are [`NetError::Kube`](crate::NetError::Kube) with a typed
//!   [`KubeError`]; the API server's `Status` object becomes
//!   [`KubeError::Api`]. The token never appears in errors or `Debug`
//!   output; object names are validated before anything is sent.
//!
//! Against the mock API server of `test_util::k8s` (feature `test-util`):
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::HttpClientOptions;
//! use legalis_net::k8s::{KubeClient, KubeConfig, WorkloadKind};
//! use legalis_net::test_util::k8s::MockKubeApi;
//!
//! let api = MockKubeApi::start()?;
//! api.accept_token("token");
//! api.add_workload(WorkloadKind::Deployment, "prod", "web", 2);
//!
//! let config = KubeConfig::explicit(&api.url(), "token", api.ca_pem().as_bytes())?;
//! let client = KubeClient::builder(config)
//!     .http_options(HttpClientOptions::new().no_proxy())
//!     .build()?;
//! let scale = client.set_replicas(WorkloadKind::Deployment, "prod", "web", 5).await?;
//! assert_eq!(scale.spec_replicas(), 5);
//! # Ok(())
//! # }
//! ```

mod client;
mod config;
mod error;
mod quantity;
mod types;

pub use client::{
    DEFAULT_ATTEMPT_TIMEOUT, DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_TOKEN_REFRESH, KubeClient,
    KubeClientBuilder,
};
pub use config::{InClusterPaths, KubeConfig, SERVICE_ACCOUNT_DIR};
pub use error::{KubeError, KubeStatus};
pub use types::{ContainerMetrics, PodMetrics, Scale, WorkloadKind};
