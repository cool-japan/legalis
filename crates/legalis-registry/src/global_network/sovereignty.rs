//! Where data of a jurisdiction may be stored and replicated.

use super::*;
use crate::error::{ServiceError, ServiceResult};

/// Data sovereignty compliance manager.
///
/// It decides on what it was told: the region and endpoint of a
/// [`RegistryNode`], and which nodes encrypt stored data
/// ([`SovereigntyManager::declare_encryption_at_rest`], the operator's
/// declaration, which the manager cannot check from outside). A node nobody
/// declared counts as not encrypting. Clones share their state.
#[derive(Debug, Clone)]
pub struct SovereigntyManager {
    /// Compliance policies by jurisdiction
    policies: Arc<Mutex<HashMap<String, SovereigntyPolicy>>>,
    /// Nodes declared to encrypt stored data
    encrypting_nodes: Arc<Mutex<HashSet<Uuid>>>,
}

impl SovereigntyManager {
    /// Creates a new sovereignty manager.
    pub fn new() -> Self {
        Self {
            policies: Arc::new(Mutex::new(HashMap::new())),
            encrypting_nodes: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Add a sovereignty policy for a jurisdiction.
    pub fn add_policy(&self, jurisdiction: String, policy: SovereigntyPolicy) {
        lock(&self.policies).insert(jurisdiction, policy);
    }

    /// Get policy for a jurisdiction.
    pub fn get_policy(&self, jurisdiction: &str) -> Option<SovereigntyPolicy> {
        lock(&self.policies).get(jurisdiction).cloned()
    }

    /// Declares whether a node encrypts the data it stores, for example with
    /// [`FieldEncryptionManager`](crate::enterprise_security::FieldEncryptionManager)
    /// or an encrypted database.
    pub fn declare_encryption_at_rest(&self, node_id: Uuid, encrypts: bool) {
        let mut nodes = lock(&self.encrypting_nodes);
        if encrypts {
            nodes.insert(node_id);
        } else {
            nodes.remove(&node_id);
        }
    }

    /// Whether a node was declared to encrypt the data it stores.
    pub fn encrypts_at_rest(&self, node_id: Uuid) -> bool {
        lock(&self.encrypting_nodes).contains(&node_id)
    }

    /// Validate if a node can store data for a jurisdiction
    /// ([`SovereigntyManager::check_storage`] says why not).
    pub fn validate_storage(&self, jurisdiction: &str, node: &RegistryNode) -> bool {
        self.check_storage(jurisdiction, node).is_ok()
    }

    /// Checks that a node may store data for a jurisdiction: it is in an
    /// allowed region and, when the policy requires encryption, was declared
    /// to encrypt what it stores. A jurisdiction without a policy allows
    /// every node.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] naming the violated rule.
    pub fn check_storage(&self, jurisdiction: &str, node: &RegistryNode) -> ServiceResult<()> {
        let Some(policy) = self.get_policy(jurisdiction) else {
            return Ok(());
        };
        if !policy.allowed_regions.contains(&node.region) {
            return Err(ServiceError::Refused(format!(
                "{jurisdiction} data may not be stored in {:?}",
                node.region
            )));
        }
        if policy.require_encryption && !self.encrypts_at_rest(node.node_id) {
            return Err(ServiceError::Refused(format!(
                "{jurisdiction} data must be encrypted at rest, and node {} was not declared to do so",
                node.node_id
            )));
        }
        Ok(())
    }

    /// Validate if data can be replicated between regions.
    ///
    /// Regions say nothing about encryption, so a cross-border replication
    /// under a policy that requires encryption is refused here; ask
    /// [`SovereigntyManager::check_replication`] about the two nodes.
    pub fn validate_replication(
        &self,
        jurisdiction: &str,
        from_region: &GeographicRegion,
        to_region: &GeographicRegion,
    ) -> bool {
        self.get_policy(jurisdiction).is_none_or(|policy| {
            policy.allows_transfer(from_region, to_region)
                && (from_region == to_region || !policy.require_encryption)
        })
    }

    /// Checks that data of a jurisdiction may be replicated from one node to
    /// another: the policy allows the transfer between their regions, the
    /// target may store the data ([`SovereigntyManager::check_storage`]) and,
    /// when the policy requires encryption, the target's endpoint is https.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] naming the violated rule.
    pub fn check_replication(
        &self,
        jurisdiction: &str,
        from: &RegistryNode,
        to: &RegistryNode,
    ) -> ServiceResult<()> {
        let Some(policy) = self.get_policy(jurisdiction) else {
            return Ok(());
        };
        if !policy.allows_transfer(&from.region, &to.region) {
            return Err(ServiceError::Refused(format!(
                "{jurisdiction} data may not be replicated from {:?} to {:?}",
                from.region, to.region
            )));
        }
        self.check_storage(jurisdiction, to)?;
        let https = to
            .endpoint
            .get(..8)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"));
        if policy.require_encryption && !https {
            return Err(ServiceError::Refused(format!(
                "{jurisdiction} data must be encrypted in transit, and '{}' is not https",
                to.endpoint
            )));
        }
        Ok(())
    }

    /// List all jurisdictions with policies.
    pub fn jurisdictions_with_policies(&self) -> Vec<String> {
        lock(&self.policies).keys().cloned().collect()
    }

    /// Count policies.
    pub fn policy_count(&self) -> usize {
        lock(&self.policies).len()
    }
}

impl Default for SovereigntyManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Data sovereignty policy for a jurisdiction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SovereigntyPolicy {
    /// Regions where data can be stored
    pub allowed_regions: Vec<GeographicRegion>,
    /// Whether cross-border replication is allowed
    pub allow_cross_border_replication: bool,
    /// Encryption required, at rest on every storing node and in transit
    pub require_encryption: bool,
    /// Data retention period in days
    pub retention_days: Option<u32>,
}

impl SovereigntyPolicy {
    /// Creates a strict policy (single region, no cross-border).
    pub fn strict(region: GeographicRegion) -> Self {
        Self {
            allowed_regions: vec![region],
            allow_cross_border_replication: false,
            require_encryption: true,
            retention_days: None,
        }
    }

    /// Creates a relaxed policy (multiple regions, cross-border allowed).
    pub fn relaxed(regions: Vec<GeographicRegion>) -> Self {
        Self {
            allowed_regions: regions,
            allow_cross_border_replication: true,
            require_encryption: false,
            retention_days: None,
        }
    }

    /// Set retention period.
    pub fn with_retention(mut self, days: u32) -> Self {
        self.retention_days = Some(days);
        self
    }

    /// Require encryption at rest and in transit.
    pub fn require_encryption(mut self) -> Self {
        self.require_encryption = true;
        self
    }

    /// Whether the regions permit a transfer: the target is an allowed
    /// region, and the same region unless cross-border replication is
    /// allowed.
    fn allows_transfer(&self, from: &GeographicRegion, to: &GeographicRegion) -> bool {
        self.allowed_regions.contains(to) && (from == to || self.allow_cross_border_replication)
    }
}
