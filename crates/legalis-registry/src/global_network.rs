//! Global Registry Network - Geo-distributed statute registry with jurisdiction-aware routing.
//!
//! This module keeps the directory of a network of statute registries and
//! decides on it; it opens no connection of its own:
//! - [`RegistryMesh`]: the nodes, their heartbeats and the latencies the
//!   operator's health checks measured between them
//! - [`JurisdictionRouter`]: the node for a request, by measured latency,
//!   load or a fixed primary, within the regions a rule allows
//! - [`SovereigntyManager`]: where data of a jurisdiction may be stored and
//!   replicated, including the encryption a policy requires
//! - [`GlobalNamespace`]: qualified statute ids
//! - [`ReplicationManager`]: the replication strategy and the log of
//!   replications reported to it

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

use crate::sync_util::lock;

mod mesh;
mod sovereignty;
#[cfg(test)]
mod tests;

pub use mesh::{LatencyEstimate, RegistryMesh};
pub use sovereignty::{SovereigntyManager, SovereigntyPolicy};

/// Geographic region for a registry node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GeographicRegion {
    /// North America (US, Canada, Mexico)
    NorthAmerica,
    /// European Union member states
    EuropeanUnion,
    /// Asia-Pacific region
    AsiaPacific,
    /// Latin America and Caribbean
    LatinAmerica,
    /// Middle East and North Africa
    MiddleEast,
    /// Sub-Saharan Africa
    Africa,
    /// Custom region with identifier
    Custom(String),
}

impl GeographicRegion {
    /// An assumed latency (in ms) between this region and another, the same
    /// in both directions.
    ///
    /// These are rough intercontinental round-trip times for pairs nobody
    /// has measured; [`RegistryMesh`] prefers measurements.
    pub fn default_latency_to(&self, other: &GeographicRegion) -> u64 {
        if self == other {
            return 5; // Same region
        }

        let one_way = |a: &GeographicRegion, b: &GeographicRegion| match (a, b) {
            (GeographicRegion::NorthAmerica, GeographicRegion::EuropeanUnion) => Some(80),
            (GeographicRegion::NorthAmerica, GeographicRegion::AsiaPacific) => Some(150),
            (GeographicRegion::EuropeanUnion, GeographicRegion::AsiaPacific) => Some(200),
            (GeographicRegion::EuropeanUnion, GeographicRegion::Africa) => Some(100),
            (GeographicRegion::NorthAmerica, GeographicRegion::LatinAmerica) => Some(60),
            _ => None,
        };
        one_way(self, other)
            .or_else(|| one_way(other, self))
            .unwrap_or(250) // Other pairs of continents
    }
}

/// A node in the global registry mesh.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryNode {
    /// Unique node identifier
    pub node_id: Uuid,
    /// Geographic region of this node
    pub region: GeographicRegion,
    /// Endpoint URL for this node
    pub endpoint: String,
    /// Jurisdictions served by this node
    pub jurisdictions: HashSet<String>,
    /// Node status
    pub status: NodeStatus,
    /// When this node was created
    pub created_at: DateTime<Utc>,
    /// Last heartbeat timestamp
    pub last_heartbeat: DateTime<Utc>,
    /// Node capacity (requests per second)
    pub capacity: u32,
    /// Current load (0.0 - 1.0)
    pub load: f64,
}

impl RegistryNode {
    /// Creates a new registry node.
    pub fn new(region: GeographicRegion, endpoint: String) -> Self {
        let now = Utc::now();
        Self {
            node_id: Uuid::new_v4(),
            region,
            endpoint,
            jurisdictions: HashSet::new(),
            status: NodeStatus::Active,
            created_at: now,
            last_heartbeat: now,
            capacity: 1000,
            load: 0.0,
        }
    }

    /// Add a jurisdiction to this node.
    pub fn add_jurisdiction(&mut self, jurisdiction: String) {
        self.jurisdictions.insert(jurisdiction);
    }

    /// Check if this node serves a specific jurisdiction.
    pub fn serves_jurisdiction(&self, jurisdiction: &str) -> bool {
        self.jurisdictions.contains(jurisdiction)
    }

    /// Update the node's heartbeat.
    pub fn heartbeat(&mut self) {
        self.last_heartbeat = Utc::now();
    }

    /// Check if the node is healthy (heartbeat within last 60 seconds).
    pub fn is_healthy(&self) -> bool {
        self.is_healthy_at(Utc::now())
    }

    /// Whether the last heartbeat is less than 60 seconds from `now` (in
    /// either direction: a heartbeat from the far future is a wrong clock,
    /// not a sign of life).
    pub fn is_healthy_at(&self, now: DateTime<Utc>) -> bool {
        (now - self.last_heartbeat).num_seconds().abs() < 60
    }

    /// Update the node's load.
    pub fn set_load(&mut self, load: f64) {
        self.load = load.clamp(0.0, 1.0);
    }

    /// Check if the node has capacity for more requests.
    pub fn has_capacity(&self) -> bool {
        self.load < 0.9 && self.status == NodeStatus::Active
    }
}

/// Status of a registry node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeStatus {
    /// Node is active and accepting requests
    Active,
    /// Node is in maintenance mode
    Maintenance,
    /// Node is draining connections
    Draining,
    /// Node is offline
    Offline,
}

/// Jurisdiction-aware routing configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JurisdictionRouter {
    /// Routing rules by jurisdiction
    routing_rules: HashMap<String, RoutingRule>,
}

impl JurisdictionRouter {
    /// Creates a new jurisdiction router.
    pub fn new() -> Self {
        Self {
            routing_rules: HashMap::new(),
        }
    }

    /// Add a routing rule for a jurisdiction.
    pub fn add_rule(&mut self, jurisdiction: String, rule: RoutingRule) {
        self.routing_rules.insert(jurisdiction, rule);
    }

    /// Get routing rule for a jurisdiction.
    pub fn get_rule(&self, jurisdiction: &str) -> Option<&RoutingRule> {
        self.routing_rules.get(jurisdiction)
    }

    /// Route a request based on jurisdiction.
    ///
    /// Candidates are the active nodes that serve the jurisdiction and are in
    /// a region the rule allows ([`RoutingRule::allows_region`]). `None`
    /// means no rule or no candidate.
    ///
    /// [`RoutingStrategy::Closest`] ranks by
    /// [`RegistryMesh::latency_to_region`]. [`RoutingStrategy::Primary`]
    /// falls back to the least loaded candidate when the primary is not one.
    pub fn route(&self, jurisdiction: &str, mesh: &RegistryMesh) -> Option<Uuid> {
        let rule = self.get_rule(jurisdiction)?;
        let candidates: Vec<RegistryNode> = mesh
            .nodes_for_jurisdiction(jurisdiction)
            .into_iter()
            .filter(|n| rule.allows_region(&n.region))
            .collect();
        let least_loaded = |nodes: &[RegistryNode]| {
            nodes
                .iter()
                .min_by(|a, b| a.load.total_cmp(&b.load))
                .map(|n| n.node_id)
        };

        match &rule.strategy {
            RoutingStrategy::Closest(region) => {
                mesh.closest_of(candidates, region).map(|n| n.node_id)
            }
            RoutingStrategy::LeastLoaded => {
                let free: Vec<RegistryNode> = candidates
                    .into_iter()
                    .filter(|n| n.has_capacity())
                    .collect();
                least_loaded(&free)
            }
            RoutingStrategy::Primary(primary) => candidates
                .iter()
                .find(|n| n.node_id == *primary)
                .map(|n| n.node_id)
                .or_else(|| least_loaded(&candidates)),
        }
    }

    /// Count routing rules.
    pub fn rule_count(&self) -> usize {
        self.routing_rules.len()
    }
}

impl Default for JurisdictionRouter {
    fn default() -> Self {
        Self::new()
    }
}

/// Routing rule for a jurisdiction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingRule {
    /// Routing strategy to use
    pub strategy: RoutingStrategy,
    /// Whether data must stay in specific regions
    pub sovereignty_required: bool,
    /// Allowed regions for data storage
    pub allowed_regions: Vec<GeographicRegion>,
}

impl RoutingRule {
    /// Creates a new routing rule with closest strategy.
    pub fn closest(region: GeographicRegion) -> Self {
        Self {
            strategy: RoutingStrategy::Closest(region),
            sovereignty_required: false,
            allowed_regions: vec![],
        }
    }

    /// Creates a new routing rule with least loaded strategy.
    pub fn least_loaded() -> Self {
        Self {
            strategy: RoutingStrategy::LeastLoaded,
            sovereignty_required: false,
            allowed_regions: vec![],
        }
    }

    /// Creates a new routing rule with primary node strategy.
    pub fn primary(node_id: Uuid) -> Self {
        Self {
            strategy: RoutingStrategy::Primary(node_id),
            sovereignty_required: false,
            allowed_regions: vec![],
        }
    }

    /// Set sovereignty requirement.
    pub fn with_sovereignty(mut self, regions: Vec<GeographicRegion>) -> Self {
        self.sovereignty_required = true;
        self.allowed_regions = regions;
        self
    }

    /// Check if a region is allowed for this rule.
    pub fn allows_region(&self, region: &GeographicRegion) -> bool {
        if !self.sovereignty_required {
            return true;
        }
        self.allowed_regions.contains(region)
    }
}

/// Routing strategy for requests.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RoutingStrategy {
    /// Route to the node with the lowest latency to the region
    Closest(GeographicRegion),
    /// Route to least loaded node
    LeastLoaded,
    /// Route to specific primary node
    Primary(Uuid),
}

/// Global statute namespace manager.
#[derive(Debug, Clone)]
pub struct GlobalNamespace {
    /// Namespace to jurisdiction mapping
    namespaces: Arc<Mutex<HashMap<String, NamespaceInfo>>>,
}

impl GlobalNamespace {
    /// Creates a new global namespace manager.
    pub fn new() -> Self {
        Self {
            namespaces: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Register a namespace for a jurisdiction.
    pub fn register_namespace(&self, namespace: String, info: NamespaceInfo) -> bool {
        lock(&self.namespaces).insert(namespace, info).is_none()
    }

    /// Get namespace info.
    pub fn get_namespace(&self, namespace: &str) -> Option<NamespaceInfo> {
        lock(&self.namespaces).get(namespace).cloned()
    }

    /// Parse a fully qualified statute ID.
    pub fn parse_fqn(&self, fqn: &str) -> Option<(String, String)> {
        let parts: Vec<&str> = fqn.split("::").collect();
        if parts.len() == 2 {
            Some((parts[0].to_string(), parts[1].to_string()))
        } else {
            None
        }
    }

    /// Create a fully qualified statute ID.
    pub fn create_fqn(&self, namespace: &str, statute_id: &str) -> String {
        format!("{}::{}", namespace, statute_id)
    }

    /// List all registered namespaces.
    pub fn list_namespaces(&self) -> Vec<String> {
        lock(&self.namespaces).keys().cloned().collect()
    }

    /// Count namespaces.
    pub fn namespace_count(&self) -> usize {
        lock(&self.namespaces).len()
    }

    /// Remove a namespace.
    pub fn remove_namespace(&self, namespace: &str) -> bool {
        lock(&self.namespaces).remove(namespace).is_some()
    }
}

impl Default for GlobalNamespace {
    fn default() -> Self {
        Self::new()
    }
}

/// Information about a registered namespace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamespaceInfo {
    /// Jurisdiction this namespace represents
    pub jurisdiction: String,
    /// Human-readable description
    pub description: String,
    /// Authority managing this namespace
    pub authority: String,
    /// When this namespace was registered
    pub registered_at: DateTime<Utc>,
}

impl NamespaceInfo {
    /// Creates a new namespace info.
    pub fn new(jurisdiction: String, description: String, authority: String) -> Self {
        Self {
            jurisdiction,
            description,
            authority,
            registered_at: Utc::now(),
        }
    }
}

/// Latency-optimized replication strategy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicationStrategy {
    /// Replication mode
    pub mode: ReplicationMode,
    /// Target replication latency in milliseconds
    pub target_latency_ms: u64,
    /// Maximum staleness allowed in seconds
    pub max_staleness_seconds: u64,
}

impl ReplicationStrategy {
    /// Creates a synchronous replication strategy.
    pub fn synchronous() -> Self {
        Self {
            mode: ReplicationMode::Synchronous,
            target_latency_ms: 100,
            max_staleness_seconds: 0,
        }
    }

    /// Creates an asynchronous replication strategy.
    pub fn asynchronous(max_staleness_seconds: u64) -> Self {
        Self {
            mode: ReplicationMode::Asynchronous,
            target_latency_ms: 1000,
            max_staleness_seconds,
        }
    }

    /// Creates a quorum-based replication strategy.
    pub fn quorum(quorum_size: usize) -> Self {
        Self {
            mode: ReplicationMode::Quorum { quorum_size },
            target_latency_ms: 200,
            max_staleness_seconds: 1,
        }
    }

    /// Set target latency.
    pub fn with_target_latency(mut self, latency_ms: u64) -> Self {
        self.target_latency_ms = latency_ms;
        self
    }
}

/// Replication mode for distributed updates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ReplicationMode {
    /// All nodes must acknowledge before completion
    Synchronous,
    /// Updates propagate asynchronously
    Asynchronous,
    /// Quorum of nodes must acknowledge
    Quorum { quorum_size: usize },
}

/// Latency-aware replication manager.
#[derive(Debug, Clone)]
pub struct ReplicationManager {
    /// Replication strategy
    strategy: Arc<Mutex<ReplicationStrategy>>,
    /// Replication log
    log: Arc<Mutex<Vec<ReplicationLogEntry>>>,
}

impl ReplicationManager {
    /// Creates a new replication manager.
    pub fn new(strategy: ReplicationStrategy) -> Self {
        Self {
            strategy: Arc::new(Mutex::new(strategy)),
            log: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Get current replication strategy.
    pub fn strategy(&self) -> ReplicationStrategy {
        lock(&self.strategy).clone()
    }

    /// Update replication strategy.
    pub fn set_strategy(&self, strategy: ReplicationStrategy) {
        *lock(&self.strategy) = strategy;
    }

    /// Record a replication operation.
    pub fn record_replication(
        &self,
        source_node: Uuid,
        target_nodes: Vec<Uuid>,
        latency_ms: u64,
        success: bool,
    ) {
        let entry = ReplicationLogEntry {
            timestamp: Utc::now(),
            source_node,
            target_nodes,
            latency_ms,
            success,
        };
        lock(&self.log).push(entry);
    }

    /// Get replication statistics.
    pub fn statistics(&self) -> ReplicationStatistics {
        let log = lock(&self.log);
        let total = log.len();
        let successful = log.iter().filter(|e| e.success).count();
        let avg_latency = if total > 0 {
            let sum: u128 = log.iter().map(|e| u128::from(e.latency_ms)).sum();
            u64::try_from(sum / total as u128).unwrap_or(u64::MAX)
        } else {
            0
        };

        ReplicationStatistics {
            total_replications: total,
            successful_replications: successful,
            failed_replications: total - successful,
            average_latency_ms: avg_latency,
        }
    }

    /// Get replication log entries.
    pub fn get_log(&self) -> Vec<ReplicationLogEntry> {
        lock(&self.log).clone()
    }

    /// Clear replication log.
    pub fn clear_log(&self) {
        lock(&self.log).clear();
    }
}

/// Log entry for a replication operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicationLogEntry {
    /// When this replication occurred
    pub timestamp: DateTime<Utc>,
    /// Source node
    pub source_node: Uuid,
    /// Target nodes
    pub target_nodes: Vec<Uuid>,
    /// Latency in milliseconds
    pub latency_ms: u64,
    /// Whether replication succeeded
    pub success: bool,
}

/// Statistics about replication operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicationStatistics {
    /// Total number of replication operations
    pub total_replications: usize,
    /// Successful replications
    pub successful_replications: usize,
    /// Failed replications
    pub failed_replications: usize,
    /// Average latency in milliseconds
    pub average_latency_ms: u64,
}

impl ReplicationStatistics {
    /// Calculate success rate (0.0 - 1.0).
    pub fn success_rate(&self) -> f64 {
        if self.total_replications == 0 {
            return 0.0;
        }
        self.successful_replications as f64 / self.total_replications as f64
    }
}
