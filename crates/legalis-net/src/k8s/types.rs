//! Typed views of the scale subresource and of pod metrics.

use serde_json::Value;

use super::error::{KubeError, invalid_response};
use super::quantity::parse_scaled;
use crate::error::NetError;

/// A workload with a scale subresource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum WorkloadKind {
    /// `apps/v1` Deployment.
    Deployment,
    /// `apps/v1` StatefulSet.
    StatefulSet,
}

impl WorkloadKind {
    /// The resource name in API paths (`deployments`, `statefulsets`).
    pub fn resource(self) -> &'static str {
        match self {
            Self::Deployment => "deployments",
            Self::StatefulSet => "statefulsets",
        }
    }
}

/// An `autoscaling/v1` Scale object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scale {
    name: String,
    namespace: String,
    spec_replicas: u32,
    status_replicas: u32,
    selector: Option<String>,
    resource_version: Option<String>,
}

fn str_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(value, |v, k| v.get(k))?.as_str()
}

fn replicas(value: &Value, path: &[&str], required: bool) -> Result<u32, NetError> {
    match path.iter().try_fold(value, |v, k| v.get(k)) {
        Some(n) => n
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| invalid_response(format!("{} is not a replica count", path.join(".")))),
        // The API server omits zero values (`omitempty`).
        None if !required => Ok(0),
        None => Err(invalid_response(format!("{} missing", path.join(".")))),
    }
}

impl Scale {
    pub(crate) fn from_json(value: &Value) -> Result<Self, NetError> {
        if value.get("kind").and_then(Value::as_str) != Some("Scale") {
            return Err(invalid_response("not a Scale object"));
        }
        Ok(Self {
            name: str_at(value, &["metadata", "name"])
                .ok_or_else(|| invalid_response("metadata.name missing"))?
                .to_string(),
            namespace: str_at(value, &["metadata", "namespace"])
                .ok_or_else(|| invalid_response("metadata.namespace missing"))?
                .to_string(),
            spec_replicas: replicas(value, &["spec", "replicas"], false)?,
            status_replicas: replicas(value, &["status", "replicas"], false)?,
            selector: str_at(value, &["status", "selector"]).map(str::to_string),
            resource_version: str_at(value, &["metadata", "resourceVersion"]).map(str::to_string),
        })
    }

    /// The workload name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The namespace.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Desired replicas (`spec.replicas`).
    pub fn spec_replicas(&self) -> u32 {
        self.spec_replicas
    }

    /// Observed replicas (`status.replicas`).
    pub fn status_replicas(&self) -> u32 {
        self.status_replicas
    }

    /// The label selector of the pods (`status.selector`).
    pub fn selector(&self) -> Option<&str> {
        self.selector.as_deref()
    }

    /// `metadata.resourceVersion`.
    pub fn resource_version(&self) -> Option<&str> {
        self.resource_version.as_deref()
    }
}

/// Usage of one container (`metrics.k8s.io/v1beta1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerMetrics {
    name: String,
    cpu_nanocores: u64,
    memory_bytes: u64,
}

impl ContainerMetrics {
    /// The container name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// CPU usage in nanocores (`250m` is 250 000 000).
    pub fn cpu_nanocores(&self) -> u64 {
        self.cpu_nanocores
    }

    /// Memory usage (working set) in bytes.
    pub fn memory_bytes(&self) -> u64 {
        self.memory_bytes
    }
}

/// Usage of one pod (`metrics.k8s.io/v1beta1` PodMetrics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodMetrics {
    name: String,
    namespace: String,
    timestamp: Option<String>,
    window: Option<String>,
    containers: Vec<ContainerMetrics>,
}

impl PodMetrics {
    pub(crate) fn from_json(value: &Value) -> Result<Self, NetError> {
        let containers = value
            .get("containers")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid_response("containers missing"))?
            .iter()
            .map(|c| {
                let name = c
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_response("container name missing"))?;
                let usage = |key: &str| {
                    c.get("usage")
                        .and_then(|u| u.get(key))
                        .and_then(Value::as_str)
                        .ok_or_else(|| invalid_response(format!("usage.{key} missing")))
                };
                Ok(ContainerMetrics {
                    name: name.to_string(),
                    cpu_nanocores: parse_scaled(usage("cpu")?, -9).map_err(NetError::from)?,
                    memory_bytes: parse_scaled(usage("memory")?, 0).map_err(NetError::from)?,
                })
            })
            .collect::<Result<Vec<_>, NetError>>()?;
        Ok(Self {
            name: str_at(value, &["metadata", "name"])
                .ok_or_else(|| invalid_response("metadata.name missing"))?
                .to_string(),
            namespace: str_at(value, &["metadata", "namespace"])
                .ok_or_else(|| invalid_response("metadata.namespace missing"))?
                .to_string(),
            timestamp: value
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_string),
            window: value
                .get("window")
                .and_then(Value::as_str)
                .map(str::to_string),
            containers,
        })
    }

    /// The pod name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The namespace.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// When the sample was taken (RFC 3339 text).
    pub fn timestamp(&self) -> Option<&str> {
        self.timestamp.as_deref()
    }

    /// The sampling window (Go duration text, e.g. `30s`).
    pub fn window(&self) -> Option<&str> {
        self.window.as_deref()
    }

    /// Per-container usage.
    pub fn containers(&self) -> &[ContainerMetrics] {
        &self.containers
    }

    /// CPU of all containers, in nanocores (saturating).
    pub fn total_cpu_nanocores(&self) -> u64 {
        self.containers
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.cpu_nanocores))
    }

    /// Memory of all containers, in bytes (saturating).
    pub fn total_memory_bytes(&self) -> u64 {
        self.containers
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.memory_bytes))
    }
}

/// A DNS-1123 subdomain (object names) or label (namespaces).
pub(crate) fn check_name(what: &'static str, name: &str, max: usize) -> Result<(), NetError> {
    let bytes = name.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= max
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'.')
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && !(what == "namespace" && name.contains('.'));
    if valid {
        Ok(())
    } else {
        Err(KubeError::InvalidName {
            what,
            name: name.chars().take(64).collect(),
        }
        .into())
    }
}
