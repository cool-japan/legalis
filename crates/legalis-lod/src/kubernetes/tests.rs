//! The target against an API server in memory, over TLS.

use super::*;
use crate::enterprise_deployment::{DeploymentConfig, DeploymentManager, Tenant};
use legalis_net::test_util::{MockHttpServer, MockResponse, RecordedRequest};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// The objects of a cluster by their paths, and the rules of the API server
/// that matter here.
#[derive(Default)]
struct Objects {
    by_path: BTreeMap<String, Value>,
    made: u64,
    /// Requests that are answered before the server fails once.
    fails_after: Option<usize>,
}

const DEPLOYMENTS: &str = "/apis/apps/v1/namespaces/law/deployments";
const SERVICES: &str = "/api/v1/namespaces/law/services";

fn status(code: u16, reason: &str) -> MockResponse {
    MockResponse::json(
        code,
        &json!({ "kind": "Status", "apiVersion": "v1", "status": "Failure", "code": code,
                 "reason": reason, "message": reason }),
    )
}

/// Takes over the members of `patch`.
fn merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target), Value::Object(patch)) => {
            for (name, value) in patch {
                merge(target.entry(name.clone()).or_insert(Value::Null), value);
            }
        }
        (target, patch) => *target = patch.clone(),
    }
}

/// The specification changed; the controller has not seen it yet.
fn bump(object: &mut Value) {
    let generation = object["metadata"]["generation"].as_u64().unwrap_or(0);
    object["metadata"]["generation"] = json!(generation + 1);
}

impl Objects {
    fn list(&self, path: &str, query: &str) -> MockResponse {
        let query = crate::iri::decode_segment(query).unwrap();
        let wanted = query.split("/instance=").nth(1).unwrap();
        let wanted = wanted.split('&').next().unwrap();
        assert!(query.contains("managed-by=legalis-lod,"), "{query}");
        let items: Vec<_> = self
            .by_path
            .iter()
            .filter(|(known, _)| known.starts_with(&format!("{path}/")))
            .map(|(_, object)| object)
            .filter(|object| {
                let labels = &object["metadata"]["labels"];
                labels[INSTANCE] == wanted && labels[MANAGED_BY] == MANAGER
            })
            .collect();
        MockResponse::json(200, &json!({ "kind": "List", "items": items }))
    }

    fn answer(&mut self, request: &RecordedRequest) -> MockResponse {
        if request.header("authorization") != Some("Bearer secret-token") {
            return status(401, "Unauthorized");
        }
        if let Some(left) = &mut self.fails_after {
            if *left == 0 {
                self.fails_after = None;
                return status(500, "InternalError");
            }
            *left -= 1;
        }
        let path = request.path().to_string();
        let query = request.query().unwrap_or_default();
        if path == DEPLOYMENTS || path == SERVICES {
            return self.list(&path, query);
        }
        let media_type = request.header("content-type");
        match request.method() {
            "GET" => match self.by_path.get(&path) {
                Some(object) => MockResponse::json(200, object),
                None => status(404, "NotFound"),
            },
            "PATCH" if path.ends_with("/scale") => {
                assert_eq!(media_type, Some("application/merge-patch+json"));
                let patch: Value = request.json().unwrap();
                let name = path.trim_end_matches("/scale");
                let Some(object) = self.by_path.get_mut(name) else {
                    return status(404, "NotFound");
                };
                let replicas = &patch["spec"]["replicas"];
                object["spec"]["replicas"] = replicas.clone();
                bump(object);
                MockResponse::json(
                    200,
                    &json!({ "kind": "Scale", "apiVersion": "autoscaling/v1",
                             "metadata": object["metadata"], "spec": { "replicas": replicas },
                             "status": { "replicas": 0 } }),
                )
            }
            "PATCH" => {
                assert_eq!(media_type, Some("application/apply-patch+yaml"));
                assert!(query.contains("fieldManager=legalis-lod"), "{query}");
                let patch: Value = request.json().unwrap();
                let uid = &patch["metadata"]["uid"];
                let object = self.by_path.entry(path).or_insert(Value::Null);
                if !uid.is_null() && object["metadata"]["uid"] != *uid {
                    return status(409, "Conflict");
                }
                if object.is_null() {
                    self.made += 1;
                    *object = json!({ "metadata": { "uid": format!("u{}", self.made) } });
                }
                merge(object, &patch);
                bump(object);
                MockResponse::json(200, object)
            }
            "DELETE" => {
                let options: Value = request.json().unwrap();
                let uid = &options["preconditions"]["uid"];
                match self.by_path.get_mut(&path) {
                    None => status(404, "NotFound"),
                    Some(object) if object["metadata"]["uid"] != *uid => status(409, "Conflict"),
                    Some(object) => {
                        // It stays until its pods are gone.
                        assert_eq!(options["propagationPolicy"], "Foreground");
                        object["metadata"]["deletionTimestamp"] = json!("2026-01-01T00:00:00Z");
                        MockResponse::json(200, object)
                    }
                }
            }
            _ => status(405, "MethodNotAllowed"),
        }
    }
}

struct Cluster {
    server: MockHttpServer,
    objects: Arc<Mutex<Objects>>,
}

impl Cluster {
    fn start() -> Self {
        let server = MockHttpServer::start_tls().unwrap();
        let objects = Arc::new(Mutex::new(Objects::default()));
        for method in ["GET", "PATCH", "DELETE"] {
            let objects = objects.clone();
            server
                .on_prefix(method, "/")
                .respond_with(move |request| objects.lock().unwrap().answer(request));
        }
        Self { server, objects }
    }

    fn settings(&self) -> KubernetesSettings {
        KubernetesSettings {
            server: self.server.base_url(),
            token: "secret-token".to_string(),
            ca_pem: self.server.pki().unwrap().ca_pem().into(),
            namespace: "law".to_string(),
            image: "registry.example/graph:1".to_string(),
            port: 8080,
        }
    }

    fn target_with(&self, settings: KubernetesSettings) -> KubernetesTarget {
        let options = HttpClientOptions::new().no_proxy();
        KubernetesTarget::with_options(settings, options, RetryPolicy::no_retries()).unwrap()
    }

    fn target(&self) -> KubernetesTarget {
        self.target_with(self.settings())
    }

    fn object(&self, path: &str) -> Value {
        self.objects.lock().unwrap().by_path[path].clone()
    }

    fn put(&self, path: &str, object: &Value) {
        let mut objects = self.objects.lock().unwrap();
        objects.by_path.insert(path.to_string(), object.clone());
    }

    /// Lets the pods of the deleted objects end.
    fn finish(&self) {
        let mut objects = self.objects.lock().unwrap();
        objects.by_path.retain(|_, object| !is_going(object));
    }

    fn fail_after(&self, requests: usize) {
        self.objects.lock().unwrap().fails_after = Some(requests);
    }

    fn paths(&self) -> Vec<String> {
        let objects = self.objects.lock().unwrap();
        objects.by_path.keys().cloned().collect()
    }

    /// Lets the controller report `available` replicas for all workloads.
    fn settle(&self, available: u64) {
        for object in self.objects.lock().unwrap().by_path.values_mut() {
            object["status"] = json!({
                "observedGeneration": object["metadata"]["generation"],
                "replicas": object["spec"]["replicas"],
                "updatedReplicas": object["spec"]["replicas"],
                "availableReplicas": available,
                "conditions": [{ "type": "Progressing", "status": "True",
                                 "reason": "NewReplicaSetAvailable" }],
            });
        }
    }
}

fn manager(config: DeploymentConfig) -> DeploymentManager {
    let mut manager = DeploymentManager::new();
    manager.register("statutes", "Statutes", config).unwrap();
    manager
}

fn replicas_of(manager: &DeploymentManager) -> usize {
    manager.get_deployment("statutes").unwrap().config.replicas
}

#[tokio::test]
async fn deploying_applies_every_shard_to_the_cluster() {
    let cluster = Cluster::start();
    let target = cluster.target();
    let mut manager = manager(DeploymentConfig::production());
    let tenant = Tenant::new("t1", "A $(HOME)", "https://law.example/t1");
    let instance = manager.get_deployment_mut("statutes").unwrap();
    instance.add_tenant(tenant).unwrap();
    let status = manager.deploy_to(&target, "statutes").await.unwrap();
    assert_eq!(status, DeploymentStatus::Deploying);
    assert_eq!(cluster.paths().len(), 8);

    let workload = cluster.object(&format!("{DEPLOYMENTS}/statutes-shard-2"));
    assert_eq!(workload["apiVersion"], "apps/v1");
    assert_eq!(workload["spec"]["replicas"], 3);
    let container = &workload["spec"]["template"]["spec"]["containers"][0];
    assert_eq!(container["image"], "registry.example/graph:1");
    let env: BTreeMap<_, _> = container["env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["name"].as_str().unwrap(), v["value"].as_str().unwrap()))
        .collect();
    for (name, value) in [
        ("LEGALIS_ENVIRONMENT", "production"),
        ("LEGALIS_SHARD_COUNT", "4"),
        ("LEGALIS_SHARD_INDEX", "2"),
        ("LEGALIS_CACHE_SIZE_MB", "4096"),
        ("LEGALIS_COMPRESSION", "true"),
        ("LEGALIS_BACKUP_FREQUENCY_HOURS", "6"),
        ("LEGALIS_MAX_CONNECTIONS", "1000"),
        ("LEGALIS_QUERY_TIMEOUT_SECONDS", "60"),
    ] {
        assert_eq!(env[name], value, "{name}");
    }
    assert!(env["LEGALIS_TENANTS"].contains("A $$(HOME)"));
    // The service finds the pods of its shard.
    let service = cluster.object(&format!("{SERVICES}/statutes-shard-2"));
    let labels = &workload["spec"]["template"]["metadata"]["labels"];
    let selector = &service["spec"]["selector"];
    for (name, value) in selector.as_object().unwrap() {
        assert_eq!(&labels[name], value);
    }
    assert_eq!(&workload["spec"]["selector"]["matchLabels"], selector);

    // The state is that of the cluster.
    for (available, expected) in [
        (3, DeploymentStatus::Running),
        (1, DeploymentStatus::Degraded),
        (0, DeploymentStatus::Deploying),
    ] {
        cluster.settle(available);
        let status = manager.refresh(&target, "statutes").await.unwrap();
        assert_eq!(status, expected);
        assert_eq!(manager.get_deployment("statutes").unwrap().status, expected);
    }
}

#[tokio::test]
async fn scaling_patches_the_cluster_and_then_the_table() {
    let cluster = Cluster::start();
    let target = cluster.target();
    let mut manager = manager(DeploymentConfig::development());
    // It does not run yet.
    assert!(manager.scale_on(&target, "statutes", 5).await.is_err());
    assert_eq!(replicas_of(&manager), 1);
    manager.deploy_to(&target, "statutes").await.unwrap();
    manager.scale_on(&target, "statutes", 5).await.unwrap();
    let workload = cluster.object(&format!("{DEPLOYMENTS}/statutes"));
    assert_eq!(workload["spec"]["replicas"], 5);
    assert_eq!(replicas_of(&manager), 5);
    let requests = cluster.server.requests();
    let patches = requests
        .iter()
        .filter(|request| request.method() == "PATCH" && request.path().ends_with("/scale"));
    assert_eq!(patches.count(), 1);
    // Another deployment changes the object that is there, not a new one.
    let uid = workload["metadata"]["uid"].clone();
    manager.deploy_to(&target, "statutes").await.unwrap();
    let workload = cluster.object(&format!("{DEPLOYMENTS}/statutes"));
    assert_eq!(workload["metadata"]["uid"], uid);
    assert_eq!(workload["spec"]["replicas"], 5);
}

#[tokio::test]
async fn objects_of_somebody_else_are_left_alone() {
    let cluster = Cluster::start();
    let foreign = json!({ "metadata": { "name": "statutes", "uid": "x", "labels": {} } });
    let path = format!("{SERVICES}/statutes");
    cluster.put(&path, &foreign);
    let target = cluster.target();
    let mut manager = manager(DeploymentConfig::development());
    assert!(manager.deploy_to(&target, "statutes").await.is_err());
    // Nothing was changed, the workload included.
    assert_eq!(cluster.paths(), std::slice::from_ref(&path));
    manager.undeploy(&target, "statutes").await.unwrap();
    assert_eq!(cluster.object(&path), foreign);
}

#[tokio::test]
async fn shards_are_not_forgotten() {
    let cluster = Cluster::start();
    let target = cluster.target();
    let mut manager = manager(DeploymentConfig::production());
    manager.deploy_to(&target, "statutes").await.unwrap();
    let instance = manager.get_deployment_mut("statutes").unwrap();
    instance.config.shard_count = 2;
    let error = manager.deploy_to(&target, "statutes").await.unwrap_err();
    assert!(error.to_string().contains("shard-2"), "{error}");
    // Removing the instance removes all of them, which takes a while.
    cluster.settle(3);
    let status = manager.undeploy(&target, "statutes").await.unwrap();
    assert_eq!(status, DeploymentStatus::Degraded);
    let status = manager.refresh(&target, "statutes").await.unwrap();
    assert_eq!(status, DeploymentStatus::Degraded);
    let instance = manager.get_deployment_mut("statutes").unwrap();
    instance.config.shard_count = 4;
    let error = manager.deploy_to(&target, "statutes").await.unwrap_err();
    assert!(error.is_pending(), "{error}");
    let error = manager.scale_on(&target, "statutes", 2).await.unwrap_err();
    assert!(error.is_pending(), "{error}");
    cluster.finish();
    assert!(cluster.paths().is_empty());
    let status = manager.refresh(&target, "statutes").await.unwrap();
    assert_eq!(status, DeploymentStatus::Stopped);
}

#[tokio::test]
async fn a_change_that_was_made_is_not_denied() {
    let cluster = Cluster::start();
    let target = cluster.target();
    let mut manager = manager(DeploymentConfig::production());
    // One list, a look at 8 objects, and 3 of them applied.
    cluster.fail_after(12);
    let error = manager.deploy_to(&target, "statutes").await.unwrap_err();
    assert!(error.to_string().contains("statutes-shard-1"), "{error}");
    assert_eq!(cluster.paths().len(), 3);
    manager.deploy_to(&target, "statutes").await.unwrap();
    assert_eq!(cluster.paths().len(), 8);

    // A look at 4 workloads, and all of them scaled: only asking for the
    // state fails.
    cluster.fail_after(8);
    let status = manager.scale_on(&target, "statutes", 5).await.unwrap();
    assert_eq!(status, DeploymentStatus::Deploying);
    assert_eq!(replicas_of(&manager), 5);
    // Two of them scaled.
    cluster.fail_after(6);
    let error = manager.scale_on(&target, "statutes", 7).await.unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("shard-0, statutes-shard-1")
            && !text.contains("before that: statutes-shard-2"),
        "{error}"
    );
    assert_eq!(replicas_of(&manager), 5);
}

#[tokio::test]
async fn what_the_cluster_refuses_is_an_error() {
    let cluster = Cluster::start();
    let mut settings = cluster.settings();
    settings.token = "wrong".to_string();
    let target = cluster.target_with(settings);
    let mut manager = manager(DeploymentConfig::development());
    let error = manager.deploy_to(&target, "statutes").await.unwrap_err();
    assert!(error.to_string().contains("401"), "{error}");
    assert!(!error.to_string().contains("wrong") && !format!("{target:?}").contains("wrong"));
    let status = manager.get_deployment("statutes").unwrap().status;
    assert_eq!(status, DeploymentStatus::Stopped);
}

#[test]
fn a_missing_setting_is_named() {
    let cluster = Cluster::start();
    type Change = fn(&mut KubernetesSettings);
    let missing: [(&str, Change); 6] = [
        ("server", |s| s.server.clear()),
        ("token", |s| s.token = " ".to_string()),
        ("certificates", |s| s.ca_pem.clear()),
        ("namespace", |s| s.namespace.clear()),
        ("image", |s| s.image.clear()),
        ("port", |s| s.port = 0),
    ];
    for (what, change) in missing {
        let mut settings = cluster.settings();
        change(&mut settings);
        let error = KubernetesTarget::new(settings).unwrap_err();
        assert!(error.is_not_configured(), "{error}");
        assert!(error.to_string().contains(what), "{error}");
    }
    for namespace in ["a/b", "A", "-a", "a?x"] {
        let mut settings = cluster.settings();
        settings.namespace = namespace.to_string();
        assert!(KubernetesTarget::new(settings).is_err(), "{namespace}");
    }
    let long = "a".repeat(51);
    for id in ["", "A", "1a", "a/b", "a-", "a.b", long.as_str()] {
        let instance = DeploymentInstance::new(id, "x", DeploymentConfig::development());
        assert!(shards(&instance).is_err(), "{id}");
    }
    assert!(replicas(usize::MAX).is_err());
}

#[test]
fn a_rollout_that_does_not_progress_has_failed() {
    let deployment = json!({
        "metadata": { "generation": 1 }, "spec": { "replicas": 1 },
        "status": { "observedGeneration": 1, "conditions": [
            { "type": "Progressing", "status": "False", "reason": "ProgressDeadlineExceeded" }
        ] },
    });
    assert_eq!(observed(&deployment), DeploymentStatus::Failed);
    assert_eq!(observed(&json!({})), DeploymentStatus::Stopped);
    assert_eq!(combined(&[], 1), DeploymentStatus::Stopped);
}
