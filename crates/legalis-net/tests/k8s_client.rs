//! Kubernetes client against the mock API server over TLS: scale
//! subresources, pod metrics, Status errors, token rotation, in-cluster
//! configuration from injected paths.

use std::sync::Arc;
use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::{HttpClientOptions, RetryPolicy};
use legalis_net::k8s::{InClusterPaths, KubeClient, KubeConfig, KubeError, WorkloadKind};
use legalis_net::test_util::ManualClock;
use legalis_net::test_util::k8s::{KubeFault, MockKubeApi};

const TOKEN: &str = "sa-token-one";

fn options() -> HttpClientOptions {
    HttpClientOptions::new().no_proxy()
}

fn explicit(api: &MockKubeApi, token: &str) -> Result<KubeClient, NetError> {
    let config = KubeConfig::explicit(&api.url(), token, api.ca_pem().as_bytes())?;
    KubeClient::builder(config)
        .http_options(options())
        .retry_policy(RetryPolicy::no_retries())
        .build()
}

fn kube_error(result: &Result<impl std::fmt::Debug, NetError>) -> &KubeError {
    match result {
        Err(error) => error
            .as_kube()
            .unwrap_or_else(|| panic!("not a Kubernetes error: {error:?}")),
        Ok(value) => panic!("expected an error, got {value:?}"),
    }
}

#[tokio::test]
async fn scale_get_and_patch_for_deployments_and_statefulsets() -> Result<(), NetError> {
    let api = MockKubeApi::start()?;
    api.accept_token(TOKEN);
    api.add_workload(WorkloadKind::Deployment, "prod", "web", 3);
    api.add_workload(WorkloadKind::StatefulSet, "prod", "db", 1);
    let client = explicit(&api, TOKEN)?;

    let scale = client
        .scale(WorkloadKind::Deployment, "prod", "web")
        .await?;
    assert_eq!(scale.name(), "web");
    assert_eq!(scale.namespace(), "prod");
    assert_eq!(scale.spec_replicas(), 3);
    assert_eq!(scale.status_replicas(), 3);
    assert_eq!(scale.selector(), Some("app=web"));

    let scaled = client
        .set_replicas(WorkloadKind::StatefulSet, "prod", "db", 4)
        .await?;
    assert_eq!(scaled.spec_replicas(), 4);
    assert_eq!(
        api.replicas(WorkloadKind::StatefulSet, "prod", "db"),
        Some(4)
    );
    assert_eq!(
        api.replicas(WorkloadKind::Deployment, "prod", "web"),
        Some(3)
    );

    let patch = api
        .requests()
        .into_iter()
        .find(|r| r.method() == "PATCH")
        .expect("PATCH sent");
    assert_eq!(
        patch.path(),
        "/apis/apps/v1/namespaces/prod/statefulsets/db/scale"
    );
    assert_eq!(
        patch.header("content-type"),
        Some("application/merge-patch+json")
    );
    assert_eq!(patch.body_text(), r#"{"spec":{"replicas":4}}"#);
    assert_eq!(patch.header("authorization"), Some("Bearer sa-token-one"));
    Ok(())
}

#[tokio::test]
async fn status_errors_are_typed() -> Result<(), NetError> {
    let api = MockKubeApi::start()?;
    api.accept_token(TOKEN);
    let client = explicit(&api, TOKEN)?;
    let missing = client.scale(WorkloadKind::Deployment, "prod", "nope").await;
    match kube_error(&missing) {
        KubeError::Api(status) => {
            assert_eq!(status.code(), 404);
            assert_eq!(status.reason(), "NotFound");
            assert!(status.is_not_found());
        }
        other => panic!("{other:?}"),
    }

    // Names are validated before anything is sent.
    let before = api.requests().len();
    let bad = client
        .scale(WorkloadKind::Deployment, "prod", "../../secrets")
        .await;
    assert!(matches!(kube_error(&bad), KubeError::InvalidName { .. }));
    assert_eq!(api.requests().len(), before);
    Ok(())
}

#[tokio::test]
async fn auth_failure_never_shows_the_token() -> Result<(), NetError> {
    let api = MockKubeApi::start()?;
    api.accept_token(TOKEN);
    api.add_workload(WorkloadKind::Deployment, "prod", "web", 1);
    let client = explicit(&api, "wrong-token-value")?;
    let result = client.scale(WorkloadKind::Deployment, "prod", "web").await;
    match kube_error(&result) {
        KubeError::Api(status) => {
            assert_eq!(status.code(), 401);
            assert!(status.is_unauthorized());
        }
        other => panic!("{other:?}"),
    }
    let text = format!(
        "{result:?} {} {client:?}",
        result
            .as_ref()
            .err()
            .map(ToString::to_string)
            .unwrap_or_default()
    );
    assert!(!text.contains("wrong-token-value"), "{text}");
    Ok(())
}

#[tokio::test]
async fn server_errors_timeouts_and_malformed_replies() -> Result<(), NetError> {
    let api = MockKubeApi::start()?;
    api.accept_token(TOKEN);
    api.add_workload(WorkloadKind::Deployment, "prod", "web", 2);
    let client = explicit(&api, TOKEN)?;

    api.set_fault(KubeFault::Status(500));
    let result = client.scale(WorkloadKind::Deployment, "prod", "web").await;
    assert!(matches!(kube_error(&result), KubeError::Api(s) if s.code() == 500));

    api.set_fault(KubeFault::MalformedReply);
    let result = client.scale(WorkloadKind::Deployment, "prod", "web").await;
    assert!(
        matches!(kube_error(&result), KubeError::InvalidResponse { .. }),
        "{result:?}"
    );

    api.set_fault(KubeFault::Delay(Duration::from_secs(3)));
    let config = KubeConfig::explicit(&api.url(), TOKEN, api.ca_pem().as_bytes())?;
    let slow = KubeClient::builder(config)
        .http_options(options())
        .retry_policy(RetryPolicy::no_retries())
        .attempt_timeout(Duration::from_millis(200))
        .build()?;
    let result = slow.scale(WorkloadKind::Deployment, "prod", "web").await;
    assert!(matches!(result, Err(ref e) if e.is_timeout()), "{result:?}");

    api.clear_fault();
    assert_eq!(
        client
            .scale(WorkloadKind::Deployment, "prod", "web")
            .await?
            .spec_replicas(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn the_ca_bundle_is_the_only_trust_anchor() -> Result<(), NetError> {
    let api = MockKubeApi::start()?;
    api.accept_token(TOKEN);
    let other = legalis_net::test_util::TestPki::generate()?;
    let config = KubeConfig::explicit(&api.url(), TOKEN, other.ca_pem().as_bytes())?;
    let client = KubeClient::builder(config)
        .http_options(options())
        .build()?;
    let result = client.scale(WorkloadKind::Deployment, "prod", "web").await;
    assert!(
        matches!(result, Err(ref e) if legalis_net::http::is_certificate_error(e)),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn pod_metrics_are_parsed_exactly() -> Result<(), NetError> {
    let api = MockKubeApi::start()?;
    api.accept_token(TOKEN);
    api.add_pod_metrics(
        "prod",
        "web-1",
        &[("app", "web")],
        &[("nginx", "250m", "64Mi"), ("sidecar", "123456n", "1G")],
    );
    api.add_pod_metrics("prod", "db-0", &[("app", "db")], &[("pg", "2", "4Gi")]);
    let client = explicit(&api, TOKEN)?;

    let pod = client.pod_metrics("prod", "web-1").await?;
    assert_eq!(pod.name(), "web-1");
    let containers = pod.containers();
    assert_eq!(containers.len(), 2);
    assert_eq!(containers[0].cpu_nanocores(), 250_000_000);
    assert_eq!(containers[0].memory_bytes(), 64 * 1024 * 1024);
    assert_eq!(containers[1].cpu_nanocores(), 123_456);
    assert_eq!(containers[1].memory_bytes(), 1_000_000_000);
    assert_eq!(pod.total_cpu_nanocores(), 250_123_456);

    let web = client.list_pod_metrics("prod", Some("app=web")).await?;
    assert_eq!(web.len(), 1);
    let all = client.list_pod_metrics("prod", None).await?;
    assert_eq!(all.len(), 2);
    let db = all.iter().find(|p| p.name() == "db-0").expect("db-0");
    assert_eq!(db.containers()[0].cpu_nanocores(), 2_000_000_000);
    assert_eq!(db.containers()[0].memory_bytes(), 4 * 1024 * 1024 * 1024);

    // An unparseable quantity is an error, never a zero.
    api.add_pod_metrics("prod", "odd", &[], &[("c", "12parsecs", "1Ki")]);
    let odd = client.pod_metrics("prod", "odd").await;
    assert!(
        matches!(kube_error(&odd), KubeError::InvalidQuantity { .. }),
        "{odd:?}"
    );
    Ok(())
}

#[tokio::test]
async fn rotated_tokens_are_reread_from_the_file() -> Result<(), NetError> {
    let dir = TempDir::new("rotation")?;
    let api = MockKubeApi::start()?;
    api.add_workload(WorkloadKind::Deployment, "default", "web", 1);
    std::fs::write(dir.path().join("token"), "token-a\n").map_err(io)?;
    std::fs::write(dir.path().join("ca.crt"), api.ca_pem()).map_err(io)?;
    std::fs::write(dir.path().join("namespace"), "default").map_err(io)?;
    let (host, port) = (api.host(), api.port().to_string());
    let env = move |name: &str| match name {
        "KUBERNETES_SERVICE_HOST" => Some(host.clone()),
        "KUBERNETES_SERVICE_PORT" => Some(port.clone()),
        _ => None,
    };
    let config = KubeConfig::in_cluster_with(&InClusterPaths::in_dir(dir.path()), env)?;
    assert_eq!(config.namespace(), "default");
    let clock = Arc::new(ManualClock::new());
    let client = KubeClient::builder(config)
        .http_options(options())
        .retry_policy(RetryPolicy::no_retries())
        .clock(clock.clone())
        .build()?;

    api.accept_token("token-a");
    client
        .scale(WorkloadKind::Deployment, "default", "web")
        .await?;

    // The kubelet rotates the token: after the refresh interval the new
    // file content is used.
    std::fs::write(dir.path().join("token"), "token-b").map_err(io)?;
    api.accept_token("token-b");
    clock.advance(Duration::from_secs(61));
    client
        .scale(WorkloadKind::Deployment, "default", "web")
        .await?;
    let last = api.requests().pop().expect("request");
    assert_eq!(last.header("authorization"), Some("Bearer token-b"));

    // Rotated before the interval ran out: a 401 makes the client re-read
    // the file and try once more.
    std::fs::write(dir.path().join("token"), "token-c").map_err(io)?;
    api.accept_token("token-c");
    client
        .scale(WorkloadKind::Deployment, "default", "web")
        .await?;
    let last = api.requests().pop().expect("request");
    assert_eq!(last.header("authorization"), Some("Bearer token-c"));

    // Without the service environment there is no in-cluster config.
    let none = KubeConfig::in_cluster_with(&InClusterPaths::in_dir(dir.path()), |_| None);
    assert!(
        matches!(none, Err(ref e) if e.is_not_configured()),
        "{none:?}"
    );
    Ok(())
}

fn io(error: std::io::Error) -> NetError {
    NetError::io("test file", error)
}

/// A unique directory under `std::env::temp_dir()`, removed on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Result<Self, NetError> {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "legalis-net-k8s-{tag}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).map_err(io)?;
        Ok(Self(path))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
