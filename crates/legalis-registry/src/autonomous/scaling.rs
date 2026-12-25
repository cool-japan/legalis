//! Where [`super::AutoScaler`] changes the number of registry nodes.
//!
//! A [`ScalingBackend`] is the platform that runs the nodes. The scaler
//! asks it to scale and records the node count the platform reports back;
//! without a backend nothing is scaled ([`crate::ServiceError::NotConfigured`]).
//! [`KubernetesScaling`] scales a Deployment or StatefulSet through the
//! scale subresource of the Kubernetes API (`legalis_net::k8s`, verified
//! TLS, bearer token or client certificate).

use std::fmt;
use std::sync::Arc;

use legalis_net::k8s::{KubeClient, WorkloadKind};

use crate::error::{ServiceError, ServiceResult};

/// The platform that runs the registry nodes.
pub trait ScalingBackend: Send + Sync + fmt::Debug {
    /// The node count the platform reports now.
    ///
    /// # Errors
    ///
    /// Whatever prevented asking the platform.
    fn current_nodes(&self) -> ServiceResult<usize>;

    /// Asks the platform for `nodes` nodes and returns the node count it
    /// reports after accepting the change.
    ///
    /// # Errors
    ///
    /// Whatever prevented the change; the platform may then still run the
    /// previous count.
    fn scale_to(&self, nodes: usize) -> ServiceResult<usize>;
}

/// A Kubernetes workload scaled through its scale subresource; the node
/// count is the workload's `spec.replicas` as the API server returns it.
pub struct KubernetesScaling {
    client: Arc<KubeClient>,
    kind: WorkloadKind,
    namespace: String,
    name: String,
}

impl fmt::Debug for KubernetesScaling {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubernetesScaling")
            .field("client", &self.client)
            .field("kind", &self.kind)
            .field("namespace", &self.namespace)
            .field("name", &self.name)
            .finish()
    }
}

impl KubernetesScaling {
    /// Scales workload `name` of `kind` in `namespace` with `client`.
    pub fn new(
        client: KubeClient,
        kind: WorkloadKind,
        namespace: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            client: Arc::new(client),
            kind,
            namespace: namespace.into(),
            name: name.into(),
        }
    }
}

impl ScalingBackend for KubernetesScaling {
    fn current_nodes(&self) -> ServiceResult<usize> {
        let client = Arc::clone(&self.client);
        let (kind, namespace, name) = (self.kind, self.namespace.clone(), self.name.clone());
        let scale = crate::runtime::block_on_dedicated(async move {
            client.scale(kind, &namespace, &name).await
        })??;
        usize::try_from(scale.spec_replicas())
            .map_err(|_| ServiceError::Internal("replica count does not fit usize".into()))
    }

    fn scale_to(&self, nodes: usize) -> ServiceResult<usize> {
        let replicas = u32::try_from(nodes)
            .map_err(|_| ServiceError::invalid(format!("{nodes} replicas exceed u32")))?;
        let client = Arc::clone(&self.client);
        let (kind, namespace, name) = (self.kind, self.namespace.clone(), self.name.clone());
        let scale = crate::runtime::block_on_dedicated(async move {
            client.set_replicas(kind, &namespace, &name, replicas).await
        })??;
        usize::try_from(scale.spec_replicas())
            .map_err(|_| ServiceError::Internal("replica count does not fit usize".into()))
    }
}
