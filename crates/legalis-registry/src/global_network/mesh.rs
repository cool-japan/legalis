//! The nodes of the network and the latencies measured between them.

use std::cmp::Ordering;
use std::fmt;
use std::time::Duration;

use legalis_core::clock::{Clock, SystemClock};

use super::*;

/// The latency between a node and a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LatencyEstimate {
    /// The round-trip time.
    pub round_trip: Duration,
    /// Whether it was measured; otherwise it is the assumption of
    /// [`GeographicRegion::default_latency_to`].
    pub measured: bool,
}

type LatencyMatrix = HashMap<(Uuid, Uuid), Duration>;

/// Geo-distributed registry mesh manager.
///
/// A directory: it does not contact the nodes. Whoever runs the health checks
/// reports heartbeats ([`RegistryMesh::heartbeat`]) and round-trip times
/// ([`RegistryMesh::record_round_trip`]). Clones share their state.
#[derive(Clone)]
pub struct RegistryMesh {
    nodes: Arc<Mutex<HashMap<Uuid, RegistryNode>>>,
    /// Smoothed round-trip times between nodes, under both orders
    latency_matrix: Arc<Mutex<LatencyMatrix>>,
    /// Time of heartbeats and health decisions
    clock: Arc<Mutex<Arc<dyn Clock>>>,
}

impl fmt::Debug for RegistryMesh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryMesh")
            .field("nodes", &self.nodes)
            .field("latency_matrix", &self.latency_matrix)
            .finish_non_exhaustive()
    }
}

impl RegistryMesh {
    /// Creates a new empty registry mesh.
    pub fn new() -> Self {
        Self {
            nodes: Arc::new(Mutex::new(HashMap::new())),
            latency_matrix: Arc::new(Mutex::new(HashMap::new())),
            clock: Arc::new(Mutex::new(Arc::new(SystemClock))),
        }
    }

    /// Takes the time of heartbeats and health decisions from `clock`.
    #[must_use]
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        *lock(&self.clock) = clock;
        self
    }

    fn now(&self) -> DateTime<Utc> {
        let clock = Arc::clone(&lock(&self.clock));
        clock.now()
    }

    /// Register a new node in the mesh.
    pub fn register_node(&self, node: RegistryNode) -> Uuid {
        let node_id = node.node_id;
        lock(&self.nodes).insert(node_id, node);
        node_id
    }

    /// Get a node by ID.
    pub fn get_node(&self, node_id: Uuid) -> Option<RegistryNode> {
        lock(&self.nodes).get(&node_id).cloned()
    }

    /// Records a sign of life of a node now; `false` for an unknown node. A
    /// node without one for 60 seconds is no longer active.
    pub fn heartbeat(&self, node_id: Uuid) -> bool {
        let now = self.now();
        match lock(&self.nodes).get_mut(&node_id) {
            Some(node) => {
                node.last_heartbeat = now;
                true
            }
            None => false,
        }
    }

    /// List all active nodes (status active and a recent heartbeat), ordered
    /// by id.
    pub fn active_nodes(&self) -> Vec<RegistryNode> {
        let now = self.now();
        let mut active: Vec<RegistryNode> = lock(&self.nodes)
            .values()
            .filter(|n| n.status == NodeStatus::Active && n.is_healthy_at(now))
            .cloned()
            .collect();
        active.sort_by_key(|n| n.node_id);
        active
    }

    /// Find nodes serving a specific jurisdiction.
    pub fn nodes_for_jurisdiction(&self, jurisdiction: &str) -> Vec<RegistryNode> {
        self.active_nodes()
            .into_iter()
            .filter(|n| n.serves_jurisdiction(jurisdiction))
            .collect()
    }

    /// Find the active node with the lowest latency to a given region, by
    /// [`RegistryMesh::latency_to_region`].
    pub fn closest_node(&self, region: &GeographicRegion) -> Option<RegistryNode> {
        self.closest_of(self.active_nodes(), region)
    }

    /// The latency between a registered node and a region: the lowest
    /// round-trip time measured between the node and any other node in the
    /// region, or the assumed one when none was measured. `None` for an
    /// unknown node.
    pub fn latency_to_region(
        &self,
        node_id: Uuid,
        region: &GeographicRegion,
    ) -> Option<LatencyEstimate> {
        let node = self.get_node(node_id)?;
        let vantages = self.nodes_in(region);
        Some(estimate(
            &lock(&self.latency_matrix),
            &vantages,
            &node,
            region,
        ))
    }

    /// Every node in the region, active or not: a measurement from there
    /// stays a measurement while the node is in maintenance.
    fn nodes_in(&self, region: &GeographicRegion) -> Vec<Uuid> {
        lock(&self.nodes)
            .values()
            .filter(|n| &n.region == region)
            .map(|n| n.node_id)
            .collect()
    }

    /// The closest of `candidates`. At equal latency a measured one comes
    /// first, then the first candidate.
    pub(super) fn closest_of(
        &self,
        candidates: Vec<RegistryNode>,
        region: &GeographicRegion,
    ) -> Option<RegistryNode> {
        let vantages = self.nodes_in(region);
        let matrix = lock(&self.latency_matrix);
        let compare = |a: &LatencyEstimate, b: &LatencyEstimate| -> Ordering {
            a.round_trip
                .cmp(&b.round_trip)
                .then(b.measured.cmp(&a.measured))
        };
        candidates
            .into_iter()
            .map(|n| (estimate(&matrix, &vantages, &n, region), n))
            .min_by(|(a, _), (b, _)| compare(a, b))
            .map(|(_, n)| n)
    }

    /// Set latency between two nodes, replacing what was measured before.
    pub fn set_latency(&self, from: Uuid, to: Uuid, latency_ms: u64) {
        let mut matrix = lock(&self.latency_matrix);
        for pair in [(from, to), (to, from)] {
            matrix.insert(pair, Duration::from_millis(latency_ms));
        }
    }

    /// Adds one measured round trip between two nodes, such as a
    /// health-check ping, and returns the smoothed value.
    ///
    /// The first sample is taken as it is; after that
    /// `srtt = 7/8 * srtt + 1/8 * sample` (RFC 6298, section 2), so one slow
    /// ping does not move traffic.
    pub fn record_round_trip(&self, from: Uuid, to: Uuid, sample: Duration) -> Duration {
        let mut matrix = lock(&self.latency_matrix);
        let smoothed = match matrix.get(&(from, to)) {
            Some(old) => (*old - *old / 8).saturating_add(sample / 8),
            None => sample,
        };
        for pair in [(from, to), (to, from)] {
            matrix.insert(pair, smoothed);
        }
        smoothed
    }

    /// Get latency between two nodes in milliseconds (the smoothed value,
    /// rounded).
    pub fn get_latency(&self, from: Uuid, to: Uuid) -> Option<u64> {
        lock(&self.latency_matrix)
            .get(&(from, to))
            .map(|d| u64::try_from((d.as_micros() + 500) / 1000).unwrap_or(u64::MAX))
    }

    /// Remove a node from the mesh, with its latencies.
    pub fn remove_node(&self, node_id: Uuid) -> bool {
        let removed = lock(&self.nodes).remove(&node_id).is_some();
        lock(&self.latency_matrix).retain(|(a, b), _| *a != node_id && *b != node_id);
        removed
    }

    /// Count total nodes in mesh.
    pub fn node_count(&self) -> usize {
        lock(&self.nodes).len()
    }
}

fn estimate(
    matrix: &LatencyMatrix,
    vantages: &[Uuid],
    node: &RegistryNode,
    region: &GeographicRegion,
) -> LatencyEstimate {
    let measured = vantages
        .iter()
        .filter(|v| **v != node.node_id)
        .filter_map(|v| matrix.get(&(*v, node.node_id)))
        .min()
        .copied();
    LatencyEstimate {
        round_trip: measured
            .unwrap_or_else(|| Duration::from_millis(node.region.default_latency_to(region))),
        measured: measured.is_some(),
    }
}

impl Default for RegistryMesh {
    fn default() -> Self {
        Self::new()
    }
}
