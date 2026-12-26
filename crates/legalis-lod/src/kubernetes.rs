//! Knowledge graphs on a Kubernetes cluster (feature `kubernetes`).
//!
//! [`KubernetesTarget`] runs every shard of an instance as a `Deployment`
//! and a `Service`, both called like the instance, or `<id>-shard-<n>` with
//! sharding. They are sent as server-side apply: the API server compares
//! them with what is there and rolls out the changes. Objects that this
//! target did not make are never changed or removed.
//!
//! The program that serves the graph is the container image you name. It
//! gets the configuration in these environment variables and has to do what
//! they say; Kubernetes only sees to the replicas:
//!
//! | Variable | From |
//! |---|---|
//! | `LEGALIS_DEPLOYMENT_ID`, `LEGALIS_DEPLOYMENT_NAME` | the instance |
//! | `LEGALIS_ENVIRONMENT` | `development`, `staging` or `production` |
//! | `LEGALIS_PORT` | the port that the `Service` leads to |
//! | `LEGALIS_SHARD_COUNT`, `LEGALIS_SHARD_INDEX` | the shards, counted from 0 |
//! | `LEGALIS_CACHE_SIZE_MB` | `cache_size_mb`, 0 without `enable_cache` |
//! | `LEGALIS_COMPRESSION` | `enable_compression`: `true` or `false` |
//! | `LEGALIS_BACKUP_FREQUENCY_HOURS` | `backup_frequency_hours` |
//! | `LEGALIS_MAX_CONNECTIONS` | `max_connections` |
//! | `LEGALIS_QUERY_TIMEOUT_SECONDS` | `query_timeout_seconds` |
//! | `LEGALIS_TENANTS` | the active tenants, as a JSON list |

use crate::enterprise_deployment::{
    DeploymentEnvironment, DeploymentInstance, DeploymentStatus, DeploymentTarget, TargetFuture,
};
use crate::{LodError, LodResult};
use legalis_net::NetError;
use legalis_net::http::{HttpClient, HttpClientOptions, Method, Request, RetryPolicy};
use legalis_net::k8s::{KubeClient, KubeConfig, WorkloadKind};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt;

#[cfg(test)]
mod tests;

/// The owner of the fields that are applied, and of the objects.
const MANAGER: &str = "legalis-lod";
const MANAGED_BY: &str = "app.kubernetes.io/managed-by";
const INSTANCE: &str = "app.kubernetes.io/instance";
const SHARD: &str = "legalis.dev/shard";

/// Most bytes of the tenants in an environment variable.
const MAX_TENANT_BYTES: usize = 100_000;
/// Most shards of an instance.
const MAX_SHARDS: usize = 1000;
const MAX_RESPONSE_BYTES: u64 = 16 << 20;

/// Which cluster to use, and what to run there. Start from
/// [`KubernetesSettings::default`], which has nothing configured.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct KubernetesSettings {
    /// The API server, `https://...`.
    pub server: String,
    /// The bearer token of a service account that may list, read, patch and
    /// delete `deployments` and `services` and patch `deployments/scale` in
    /// the namespace.
    pub token: String,
    /// The certificates (PEM) of the cluster; no others are trusted.
    pub ca_pem: Vec<u8>,
    /// The namespace, which has to exist.
    pub namespace: String,
    /// The container image that serves a graph.
    pub image: String,
    /// The port it listens on.
    pub port: u16,
}

impl fmt::Debug for KubernetesSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubernetesSettings")
            .field("server", &self.server)
            .field("token", &"<redacted>")
            .field("namespace", &self.namespace)
            .field("image", &self.image)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// Runs instances on a Kubernetes cluster.
#[derive(Debug)]
pub struct KubernetesTarget {
    settings: KubernetesSettings,
    http: HttpClient,
    scale: KubeClient,
}

fn failed(error: NetError) -> LodError {
    let text = format!("Kubernetes: {error}");
    if error.is_not_configured() {
        LodError::not_configured(text)
    } else if error.is_outcome_unknown() {
        LodError::outcome_unknown(text)
    } else {
        LodError::SerializationError(text)
    }
}

fn refused(what: impl fmt::Display) -> LodError {
    LodError::SerializationError(format!("Kubernetes: {what}"))
}

/// Whether a text is a DNS label (RFC 1123) of at most `length` characters.
fn is_label(text: &str, length: usize) -> bool {
    !text.is_empty()
        && text.len() <= length
        && !text.starts_with('-')
        && !text.ends_with('-')
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The kinds of objects that make up a shard.
#[derive(Clone, Copy)]
enum Kind {
    Deployment,
    Service,
}

impl Kind {
    const ALL: [Self; 2] = [Self::Deployment, Self::Service];

    fn api_version(self) -> &'static str {
        match self {
            Self::Deployment => "apps/v1",
            Self::Service => "v1",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Deployment => "Deployment",
            Self::Service => "Service",
        }
    }

    /// The path of the API group, and the resource.
    fn path(self) -> (&'static str, &'static str) {
        match self {
            Self::Deployment => ("apis/apps/v1", "deployments"),
            Self::Service => ("api/v1", "services"),
        }
    }
}

/// One shard: its number and the name of its objects.
struct Shard {
    index: usize,
    name: String,
}

fn shards(instance: &DeploymentInstance) -> LodResult<Vec<Shard>> {
    let id = instance.id.as_str();
    // The rest of the 63 characters is for the number of the shard.
    if !is_label(id, 50) || !id.starts_with(|c: char| c.is_ascii_lowercase()) {
        return Err(refused(format!(
            "{id:?} is no name for a service: use at most 50 lower-case letters, digits and \
             hyphens, a letter first"
        )));
    }
    let config = &instance.config;
    if !config.enable_sharding {
        return Ok(vec![Shard {
            index: 0,
            name: id.to_string(),
        }]);
    }
    if config.shard_count == 0 || config.shard_count > MAX_SHARDS {
        return Err(refused(format!("{} shards", config.shard_count)));
    }
    Ok((0..config.shard_count)
        .map(|index| Shard {
            index,
            name: format!("{id}-shard-{index}"),
        })
        .collect())
}

fn replicas(count: usize) -> LodResult<u32> {
    // The field is a signed integer of 32 bits.
    i32::try_from(count)
        .ok()
        .and_then(|count| u32::try_from(count).ok())
        .ok_or_else(|| refused(format!("{count} replicas")))
}

/// Whether an object was deleted and is only there until its pods are gone.
fn is_going(object: &Value) -> bool {
    !object["metadata"]["deletionTimestamp"].is_null()
}

/// Adds to an error what was changed before it.
fn partly(error: LodError, changed: &[String]) -> LodError {
    if changed.is_empty() {
        return error;
    }
    let more = format!("; changed before that: {}", changed.join(", "));
    match error {
        LodError::MissingMetadata(text) => LodError::MissingMetadata(text + &more),
        LodError::SerializationError(text) => LodError::SerializationError(text + &more),
        other => refused(format!("{other}{more}")),
    }
}

/// The state of a shard as its `Deployment` reports it. One that is being
/// removed is degraded: some of its pods may still answer.
fn observed(deployment: &Value) -> DeploymentStatus {
    if is_going(deployment) {
        return DeploymentStatus::Degraded;
    }
    let number = |path: &str| {
        deployment
            .pointer(path)
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let wanted = number("/spec/replicas");
    if number("/status/observedGeneration") < number("/metadata/generation") {
        return DeploymentStatus::Deploying;
    }
    let progress = deployment
        .pointer("/status/conditions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|condition| condition["type"] == "Progressing");
    if progress.is_some_and(|condition| condition["status"] == "False") {
        return DeploymentStatus::Failed;
    }
    let available = number("/status/availableReplicas");
    if wanted == 0 {
        DeploymentStatus::Stopped
    } else if number("/status/updatedReplicas") >= wanted
        && available >= wanted
        && number("/status/replicas") <= wanted
    {
        DeploymentStatus::Running
    } else if available > 0
        && progress.is_some_and(|condition| condition["reason"] == "NewReplicaSetAvailable")
    {
        // The rollout was complete, and then replicas were lost.
        DeploymentStatus::Degraded
    } else {
        DeploymentStatus::Deploying
    }
}

/// The state of an instance: that of its worst shard.
fn combined(deployments: &[Value], shards: usize) -> DeploymentStatus {
    let states: Vec<_> = deployments.iter().map(observed).collect();
    if states.iter().all(|s| *s == DeploymentStatus::Stopped) {
        return DeploymentStatus::Stopped;
    }
    for worst in [DeploymentStatus::Failed, DeploymentStatus::Deploying] {
        if states.contains(&worst) {
            return worst;
        }
    }
    if states.len() < shards || states.iter().any(|s| *s != DeploymentStatus::Running) {
        return DeploymentStatus::Degraded;
    }
    DeploymentStatus::Running
}

impl KubernetesTarget {
    /// Connects to a cluster; nothing is sent yet.
    ///
    /// # Errors
    ///
    /// [`LodError::is_not_configured`] names a setting that is missing;
    /// other errors name one that is invalid.
    pub fn new(settings: KubernetesSettings) -> LodResult<Self> {
        Self::with_options(settings, HttpClientOptions::new(), RetryPolicy::new())
    }

    /// As [`Self::new`], with options such as a time limit. The
    /// certificates are always those of the settings, and redirects are not
    /// followed.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn with_options(
        settings: KubernetesSettings,
        options: HttpClientOptions,
        retry: RetryPolicy,
    ) -> LodResult<Self> {
        for (what, missing) in [
            ("the Kubernetes API server", settings.server.is_empty()),
            (
                "a Kubernetes bearer token",
                settings.token.trim().is_empty(),
            ),
            (
                "the certificates of the Kubernetes cluster",
                settings.ca_pem.is_empty(),
            ),
            ("a Kubernetes namespace", settings.namespace.is_empty()),
            (
                "a container image that serves the graph",
                settings.image.is_empty(),
            ),
            ("the port of the container", settings.port == 0),
        ] {
            if missing {
                return Err(LodError::not_configured(what));
            }
        }
        if !is_label(&settings.namespace, 63) {
            return Err(refused(format!("the namespace {:?}", settings.namespace)));
        }
        let config = KubeConfig::explicit(&settings.server, &settings.token, &settings.ca_pem)
            .map_err(failed)?;
        let server = config.server().trim_end_matches('/').to_string();
        let scale = KubeClient::builder(config)
            .http_options(options.clone())
            .retry_policy(retry.clone())
            .build()
            .map_err(failed)?;
        let options = options
            .without_public_roots()
            .add_root_certificates_pem(&settings.ca_pem)
            .map_err(failed)?
            .max_redirects(0);
        let http = HttpClient::builder(options)
            .retry_policy(retry)
            .max_response_bytes(MAX_RESPONSE_BYTES)
            .build()
            .map_err(failed)?;
        Ok(Self {
            settings: KubernetesSettings { server, ..settings },
            http,
            scale,
        })
    }

    fn url(&self, kind: Kind, rest: &str) -> String {
        let (group, resource) = kind.path();
        format!(
            "{}/{group}/namespaces/{}/{resource}{rest}",
            self.settings.server, self.settings.namespace,
        )
    }

    /// Sends a request; `None` when the object does not exist.
    async fn send(&self, request: Request) -> LodResult<Option<Value>> {
        let request = request
            .bearer_auth(self.settings.token.trim())
            .and_then(|request| request.header("accept", "application/json"))
            .map_err(failed)?;
        match self.http.send(request).await {
            Ok(response) => response.json().map(Some).map_err(failed),
            Err(error) if error.status() == Some(404) => Ok(None),
            Err(error) => Err(failed(error)),
        }
    }

    fn no_namespace(&self) -> LodError {
        refused(format!("there is no namespace {}", self.settings.namespace))
    }

    /// The object of this name, which has to be one of this instance.
    async fn own(&self, kind: Kind, id: &str, name: &str) -> LodResult<Option<Value>> {
        let request = Request::get(&self.url(kind, &format!("/{name}"))).map_err(failed)?;
        let Some(object) = self.send(request).await? else {
            return Ok(None);
        };
        let labels = &object["metadata"]["labels"];
        if labels[MANAGED_BY] != MANAGER || labels[INSTANCE] != id {
            return Err(refused(format!(
                "the {} {name} exists and was not made for {id}",
                kind.name()
            )));
        }
        if is_going(&object) {
            return Err(LodError::pending(format!(
                "Kubernetes: the {} {name} is still being removed",
                kind.name()
            )));
        }
        Ok(Some(object))
    }

    /// All objects of an instance.
    async fn all(&self, kind: Kind, id: &str) -> LodResult<Vec<Value>> {
        let selector = format!("{MANAGED_BY}={MANAGER},{INSTANCE}={id}");
        let selector = crate::iri::encode_segment(&selector);
        let mut objects = Vec::new();
        let mut from = String::new();
        loop {
            let query = format!("?limit=500&labelSelector={selector}{from}");
            let request = Request::get(&self.url(kind, &query)).map_err(failed)?;
            let mut list = self
                .send(request)
                .await?
                .ok_or_else(|| self.no_namespace())?;
            match list["items"].take() {
                Value::Array(items) => objects.extend(items),
                _ => return Err(refused("the answer is no list")),
            }
            if objects.len() > 2 * MAX_SHARDS {
                return Err(refused(format!("{id} has too many objects")));
            }
            match list["metadata"]["continue"].as_str() {
                Some(next) if !next.is_empty() => {
                    from = format!("&continue={}", crate::iri::encode_segment(next));
                }
                _ => return Ok(objects),
            }
        }
    }

    /// The variables of the container.
    fn variables(
        &self,
        instance: &DeploymentInstance,
        index: usize,
        shards: usize,
    ) -> LodResult<Vec<Value>> {
        let config = &instance.config;
        let tenants: Vec<_> = instance.tenants.iter().filter(|t| t.active).collect();
        let tenants = serde_json::to_string(&tenants).map_err(refused)?;
        if tenants.len() > MAX_TENANT_BYTES {
            return Err(refused("the tenants do not fit into a variable"));
        }
        let environment = match config.environment {
            DeploymentEnvironment::Development => "development",
            DeploymentEnvironment::Staging => "staging",
            DeploymentEnvironment::Production => "production",
        };
        let cache = if config.enable_cache {
            config.cache_size_mb
        } else {
            0
        };
        let variables = [
            ("DEPLOYMENT_ID", instance.id.clone()),
            ("DEPLOYMENT_NAME", instance.name.clone()),
            ("ENVIRONMENT", environment.to_string()),
            ("PORT", self.settings.port.to_string()),
            ("SHARD_COUNT", shards.to_string()),
            ("SHARD_INDEX", index.to_string()),
            ("CACHE_SIZE_MB", cache.to_string()),
            ("COMPRESSION", config.enable_compression.to_string()),
            (
                "BACKUP_FREQUENCY_HOURS",
                config.backup_frequency_hours.to_string(),
            ),
            ("MAX_CONNECTIONS", config.max_connections.to_string()),
            (
                "QUERY_TIMEOUT_SECONDS",
                config.query_timeout_seconds.to_string(),
            ),
            ("TENANTS", tenants),
        ];
        Ok(variables
            .into_iter()
            .map(|(name, value)| {
                // `$(NAME)` in a value would be replaced; `$$` stands for `$`.
                json!({ "name": format!("LEGALIS_{name}"), "value": value.replace('$', "$$") })
            })
            .collect())
    }

    /// The `Deployment` or `Service` of a shard.
    fn manifest(
        &self,
        kind: Kind,
        instance: &DeploymentInstance,
        shard: &Shard,
        shards: usize,
    ) -> LodResult<Value> {
        let index = shard.index.to_string();
        let selector = json!({ INSTANCE: instance.id, SHARD: index });
        let labels = json!({ MANAGED_BY: MANAGER, INSTANCE: instance.id, SHARD: index });
        let port = self.settings.port;
        let spec = match kind {
            Kind::Service => json!({
                "selector": selector,
                "ports": [{ "name": "http", "protocol": "TCP", "port": port, "targetPort": port }],
            }),
            Kind::Deployment => json!({
                "replicas": replicas(instance.config.replicas)?,
                "selector": { "matchLabels": selector },
                "template": {
                    "metadata": { "labels": labels },
                    "spec": { "containers": [{
                        "name": "graph",
                        "image": self.settings.image,
                        "env": self.variables(instance, shard.index, shards)?,
                        "ports": [{ "name": "http", "protocol": "TCP", "containerPort": port }],
                        "readinessProbe": { "tcpSocket": { "port": port } },
                    }] },
                },
            }),
        };
        Ok(json!({
            "apiVersion": kind.api_version(),
            "kind": kind.name(),
            "metadata": {
                "name": shard.name,
                "namespace": self.settings.namespace,
                "labels": labels,
            },
            "spec": spec,
        }))
    }

    async fn apply_all(&self, instance: &DeploymentInstance) -> LodResult<DeploymentStatus> {
        let shards = shards(instance)?;
        let names: BTreeSet<&str> = shards.iter().map(|shard| shard.name.as_str()).collect();
        // Fewer shards than before would leave their data behind.
        for object in self.all(Kind::Deployment, &instance.id).await? {
            let name = object["metadata"]["name"].as_str().unwrap_or_default();
            if !names.contains(name) {
                return Err(refused(format!(
                    "{name} runs and is no longer a shard of {}: remove the instance first",
                    instance.id
                )));
            }
        }
        // Everything is looked at before anything is changed.
        let mut objects = Vec::new();
        for shard in &shards {
            for kind in Kind::ALL {
                let mut manifest = self.manifest(kind, instance, shard, shards.len())?;
                if let Some(present) = self.own(kind, &instance.id, &shard.name).await? {
                    // Refused when it was replaced by another one since.
                    manifest["metadata"]["uid"] = present["metadata"]["uid"].clone();
                }
                objects.push((kind, &shard.name, manifest));
            }
        }
        let mut applied = Vec::new();
        let mut changed = Vec::new();
        for (kind, name, manifest) in objects {
            let query = format!("/{name}?fieldManager={MANAGER}&force=true&fieldValidation=Strict");
            // JSON is YAML too.
            let body = serde_json::to_vec(&manifest).map_err(refused)?;
            let request = Request::new(Method::Patch, &self.url(kind, &query))
                .and_then(|request| request.body(body, "application/apply-patch+yaml"))
                .map_err(failed)?
                .idempotent(true);
            let answer = self
                .send(request)
                .await
                .and_then(|answer| answer.ok_or_else(|| self.no_namespace()))
                .map_err(|error| partly(error, &changed))?;
            changed.push(format!("{} {name}", kind.name()));
            if answer["kind"] != kind.name() || answer["metadata"]["name"] != name.as_str() {
                return Err(LodError::outcome_unknown(format!(
                    "Kubernetes: the answer to applying {name} is another object"
                )));
            }
            if matches!(kind, Kind::Deployment) {
                applied.push(answer);
            }
        }
        Ok(combined(&applied, shards.len()))
    }

    async fn scale_all(
        &self,
        instance: &DeploymentInstance,
        count: usize,
    ) -> LodResult<DeploymentStatus> {
        let count = replicas(count)?;
        let shards = shards(instance)?;
        for shard in &shards {
            let present = self.own(Kind::Deployment, &instance.id, &shard.name);
            if present.await?.is_none() {
                return Err(refused(format!("{} does not run", shard.name)));
            }
        }
        let mut changed = Vec::new();
        for shard in &shards {
            let namespace = &self.settings.namespace;
            self.scale
                .set_replicas(WorkloadKind::Deployment, namespace, &shard.name, count)
                .await
                .map_err(|error| partly(failed(error), &changed))?;
            changed.push(shard.name.clone());
        }
        // The cluster confirmed the number. That it cannot be asked for the
        // state now must not look as if it had not.
        let status = self.status_of(instance).await;
        Ok(status.unwrap_or(DeploymentStatus::Deploying))
    }

    async fn status_of(&self, instance: &DeploymentInstance) -> LodResult<DeploymentStatus> {
        let expected = shards(instance)?.len();
        let deployments = self.all(Kind::Deployment, &instance.id).await?;
        Ok(combined(&deployments, expected))
    }

    async fn remove_all(&self, instance: &DeploymentInstance) -> LodResult<DeploymentStatus> {
        shards(instance)?;
        let mut changed = Vec::new();
        for kind in [Kind::Service, Kind::Deployment] {
            for object in self.all(kind, &instance.id).await? {
                let metadata = &object["metadata"];
                let name = metadata["name"]
                    .as_str()
                    .filter(|name| is_label(name, 63))
                    .ok_or_else(|| refused("an object without a name"))?;
                // Only the object that was looked at, and its pods with it.
                let options = json!({
                    "apiVersion": "v1",
                    "kind": "DeleteOptions",
                    "propagationPolicy": "Foreground",
                    "preconditions": { "uid": metadata["uid"] },
                });
                let request = Request::delete(&self.url(kind, &format!("/{name}")))
                    .and_then(|request| request.json(&options))
                    .map_err(failed)?;
                self.send(request)
                    .await
                    .map_err(|error| partly(error, &changed))?;
                changed.push(format!("{} {name}", kind.name()));
            }
        }
        // As above; the pods may still run.
        let status = self.status_of(instance).await;
        Ok(status.unwrap_or(DeploymentStatus::Degraded))
    }
}

impl DeploymentTarget for KubernetesTarget {
    fn apply<'a>(&'a self, instance: &'a DeploymentInstance) -> TargetFuture<'a, DeploymentStatus> {
        Box::pin(self.apply_all(instance))
    }

    fn scale<'a>(
        &'a self,
        instance: &'a DeploymentInstance,
        replicas: usize,
    ) -> TargetFuture<'a, DeploymentStatus> {
        Box::pin(self.scale_all(instance, replicas))
    }

    fn observe<'a>(
        &'a self,
        instance: &'a DeploymentInstance,
    ) -> TargetFuture<'a, DeploymentStatus> {
        Box::pin(self.status_of(instance))
    }

    fn remove<'a>(
        &'a self,
        instance: &'a DeploymentInstance,
    ) -> TargetFuture<'a, DeploymentStatus> {
        Box::pin(self.remove_all(instance))
    }
}
