//! Autonomous Registry Management - Self-healing, auto-scaling, and intelligent monitoring.
//!
//! This module provides autonomous management capabilities:
//! - Self-healing registry nodes with automatic failure recovery
//! - Auto-scaling based on load metrics and predictions
//! - Predictive capacity planning using historical data
//! - Automated backup verification and integrity checking
//! - Anomaly-based intrusion detection with threat scoring

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::lock;
use legalis_core::clock::{Clock, SystemClock};

mod backup;
mod capacity;
mod intrusion;
mod recovery;
mod scaling;
mod stats;

#[cfg(feature = "compression")]
pub(crate) use backup::gunzip;
pub use backup::{
    BACKUP_MANIFEST_VERSION, BackupManifest, MAX_BACKUP_BYTES, MAX_RESTORED_BACKUP_BYTES,
    backup_checksum,
};
pub use capacity::{
    CAPACITY_REGRESSION_WINDOW, CapacityForecast, DEFAULT_LOAD_TOLERANCE,
    DEFAULT_TARGET_UTILIZATION, MIN_CAPACITY_SAMPLES,
};
pub use intrusion::{
    BASELINE_HALF_CONFIDENCE, FAILED_LOGIN_BURST, FAILED_LOGIN_WINDOW_MINUTES, MAX_GAPS_PER_USER,
    MAX_TRACKED_USERS, MIN_BASELINE_EVENTS, RARE_HOUR_PROBABILITY,
};
pub use recovery::{
    CommandRecoveryExecutor, DEFAULT_RECOVERY_TIMEOUT, MAX_RECOVERY_OUTPUT, RecoveryCommand,
    RecoveryExecutor, RecoveryOutcome,
};
pub use scaling::{KubernetesScaling, ScalingBackend};
#[cfg(test)]
mod tests_backup;
#[cfg(test)]
mod tests_capacity;
#[cfg(test)]
mod tests_intrusion;
#[cfg(test)]
mod tests_recovery;
#[cfg(test)]
mod tests_scaling;

// ============================================================================
// 1. Self-Healing Registry Nodes
// ============================================================================

/// Health status of a registry node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeHealth {
    /// Node is healthy and operating normally
    Healthy,
    /// Node is degraded but operational
    Degraded,
    /// Node has failed and requires intervention
    Failed,
    /// Node is recovering from failure
    Recovering,
}

/// A healable registry node with automatic recovery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealableNode {
    /// Node identifier
    pub node_id: Uuid,
    /// Current health status
    pub health: NodeHealth,
    /// Last health check timestamp
    pub last_check: DateTime<Utc>,
    /// Number of consecutive failures
    pub failure_count: u32,
    /// Recovery attempts made
    pub recovery_attempts: u32,
    /// Maximum recovery attempts before manual intervention
    pub max_recovery_attempts: u32,
    /// Last known error
    pub last_error: Option<String>,
}

impl HealableNode {
    /// Creates a new healable node.
    pub fn new(node_id: Uuid) -> Self {
        Self {
            node_id,
            health: NodeHealth::Healthy,
            last_check: Utc::now(),
            failure_count: 0,
            recovery_attempts: 0,
            max_recovery_attempts: 3,
            last_error: None,
        }
    }

    /// Report a health check result.
    pub fn report_health(&mut self, is_healthy: bool, error: Option<String>) {
        self.last_check = Utc::now();

        if is_healthy {
            self.failure_count = 0;
            if self.health == NodeHealth::Recovering {
                self.health = NodeHealth::Healthy;
                self.recovery_attempts = 0;
            }
        } else {
            self.failure_count += 1;
            self.last_error = error;

            if self.failure_count >= 3 {
                self.health = NodeHealth::Failed;
            } else if self.failure_count >= 1 {
                self.health = NodeHealth::Degraded;
            }
        }
    }

    /// The action the next recovery attempt would take, without changing
    /// the node.
    #[must_use]
    pub fn next_recovery_action(&self) -> RecoveryAction {
        if self.recovery_attempts >= self.max_recovery_attempts {
            return RecoveryAction::RequiresManualIntervention;
        }
        match self.failure_count {
            1..=2 => RecoveryAction::SoftRestart,
            3..=5 => RecoveryAction::HardRestart,
            _ => RecoveryAction::Failover,
        }
    }

    /// Records a recovery attempt: counts it, marks the node `Recovering`
    /// and returns the action to take. This only updates the node's state;
    /// [`SelfHealingManager::try_heal_nodes`] carries the action out.
    pub fn attempt_recovery(&mut self) -> RecoveryAction {
        let action = self.next_recovery_action();
        if action != RecoveryAction::RequiresManualIntervention {
            self.recovery_attempts += 1;
            self.health = NodeHealth::Recovering;
        }
        action
    }

    /// Check if node needs healing.
    pub fn needs_healing(&self) -> bool {
        matches!(self.health, NodeHealth::Degraded | NodeHealth::Failed)
    }

    /// Reset recovery state after successful manual intervention.
    pub fn reset_recovery(&mut self) {
        self.recovery_attempts = 0;
        self.failure_count = 0;
        self.health = NodeHealth::Healthy;
        self.last_error = None;
    }
}

/// Actions that can be taken to recover a failed node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecoveryAction {
    /// Soft restart (restart service)
    SoftRestart,
    /// Hard restart (restart container/VM)
    HardRestart,
    /// Failover to backup node
    Failover,
    /// Requires manual intervention
    RequiresManualIntervention,
}

/// Self-healing manager for registry nodes: tracks their health and
/// carries out recovery actions through a [`RecoveryExecutor`]
/// ([`SelfHealingManager::with_executor`]).
#[derive(Debug, Clone)]
pub struct SelfHealingManager {
    nodes: Arc<Mutex<HashMap<Uuid, HealableNode>>>,
    healing_log: Arc<Mutex<Vec<HealingEvent>>>,
    recovery: Arc<Mutex<RecoveryState>>,
}

#[derive(Debug)]
struct RecoveryState {
    executor: Option<Arc<dyn RecoveryExecutor>>,
    clock: Arc<dyn Clock>,
    outcomes: Vec<RecoveryOutcome>,
}

impl SelfHealingManager {
    /// Creates a new self-healing manager.
    pub fn new() -> Self {
        Self {
            nodes: Arc::new(Mutex::new(HashMap::new())),
            healing_log: Arc::new(Mutex::new(Vec::new())),
            recovery: Arc::new(Mutex::new(RecoveryState {
                executor: None,
                clock: Arc::new(SystemClock),
                outcomes: Vec::new(),
            })),
        }
    }

    /// Carries out recovery actions with `executor`.
    #[must_use]
    pub fn with_executor(self, executor: Arc<dyn RecoveryExecutor>) -> Self {
        lock(&self.recovery).executor = Some(executor);
        self
    }

    /// Takes event times from `clock`.
    #[must_use]
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        lock(&self.recovery).clock = clock;
        self
    }

    fn now(&self) -> DateTime<Utc> {
        lock(&self.recovery).clock.now()
    }

    /// Register a node for monitoring.
    pub fn register_node(&self, node: HealableNode) {
        lock(&self.nodes).insert(node.node_id, node);
    }

    /// Report node health status.
    pub fn report_health(&self, node_id: Uuid, is_healthy: bool, error: Option<String>) {
        let now = self.now();
        let changed = {
            let mut nodes = lock(&self.nodes);
            nodes.get_mut(&node_id).and_then(|node| {
                let old_health = node.health.clone();
                node.report_health(is_healthy, error);
                node.last_check = now;
                let new_health = node.health.clone();
                (old_health != new_health).then_some((old_health, new_health))
            })
        };
        if let Some((old_health, new_health)) = changed {
            self.log_event(HealingEvent {
                timestamp: now,
                node_id,
                old_health,
                new_health,
                action_taken: None,
            });
        }
    }

    /// The actions a healing pass would take now, by node id, without
    /// changing anything.
    #[must_use]
    pub fn plan_recovery(&self) -> Vec<(Uuid, RecoveryAction)> {
        let mut plan: Vec<(Uuid, RecoveryAction)> = lock(&self.nodes)
            .values()
            .filter(|n| n.needs_healing())
            .map(|n| (n.node_id, n.next_recovery_action()))
            .collect();
        plan.sort_by_key(|(id, _)| *id);
        plan
    }

    /// Heals the unhealthy nodes through the executor; returns the actions
    /// that the executor reported as carried out. Without an executor
    /// nothing is done and the result is empty.
    #[deprecated(
        since = "0.1.7",
        note = "it cannot report a missing executor or failed actions; use try_heal_nodes"
    )]
    pub fn heal_nodes(&self) -> Vec<(Uuid, RecoveryAction)> {
        self.try_heal_nodes()
            .map(|outcomes| {
                outcomes
                    .into_iter()
                    .filter(|o| o.succeeded)
                    .map(|o| (o.node_id, o.action))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Heals every unhealthy node (in node-id order): records the attempt
    /// ([`HealableNode::attempt_recovery`]), carries the action out with
    /// the executor, and logs a [`HealingEvent`] and a [`RecoveryOutcome`].
    /// A node whose action succeeded stays `Recovering` until a healthy
    /// report; a node whose action failed is marked `Failed` with the
    /// error. A node that requires manual intervention is reported with a
    /// failed outcome, and the executor is not called for it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without an executor; no node is
    /// changed then.
    pub fn try_heal_nodes(&self) -> ServiceResult<Vec<RecoveryOutcome>> {
        let executor = lock(&self.recovery).executor.clone().ok_or_else(|| {
            ServiceError::not_configured("recovery executor (SelfHealingManager::with_executor)")
        })?;
        let planned: Vec<(HealableNode, NodeHealth, RecoveryAction)> = {
            let mut nodes = lock(&self.nodes);
            let mut ids: Vec<Uuid> = nodes
                .values()
                .filter(|n| n.needs_healing())
                .map(|n| n.node_id)
                .collect();
            ids.sort();
            ids.into_iter()
                .filter_map(|id| {
                    nodes.get_mut(&id).map(|node| {
                        let before = node.health.clone();
                        let action = node.attempt_recovery();
                        (node.clone(), before, action)
                    })
                })
                .collect()
        };
        let mut outcomes = Vec::with_capacity(planned.len());
        for (node, before, action) in planned {
            let started_at = self.now();
            let result = if action == RecoveryAction::RequiresManualIntervention {
                Err(ServiceError::Refused(
                    "manual intervention required; nothing was executed".into(),
                ))
            } else {
                executor.execute(&node, &action)
            };
            let outcome = RecoveryOutcome::new(node.node_id, action.clone(), started_at, result);
            let after = {
                let mut nodes = lock(&self.nodes);
                match nodes.get_mut(&node.node_id) {
                    Some(current) if !outcome.succeeded => {
                        if action != RecoveryAction::RequiresManualIntervention {
                            current.health = NodeHealth::Failed;
                        }
                        current.last_error = Some(outcome.detail.clone());
                        current.health.clone()
                    }
                    Some(current) => current.health.clone(),
                    None => before.clone(),
                }
            };
            if action != RecoveryAction::RequiresManualIntervention {
                self.log_event(HealingEvent {
                    timestamp: started_at,
                    node_id: node.node_id,
                    old_health: before,
                    new_health: after,
                    action_taken: Some(action),
                });
            }
            lock(&self.recovery).outcomes.push(outcome.clone());
            outcomes.push(outcome);
        }
        Ok(outcomes)
    }

    /// Every recovery outcome so far.
    #[must_use]
    pub fn recovery_outcomes(&self) -> Vec<RecoveryOutcome> {
        lock(&self.recovery).outcomes.clone()
    }

    /// Get node health status.
    pub fn get_node_health(&self, node_id: Uuid) -> Option<NodeHealth> {
        lock(&self.nodes).get(&node_id).map(|n| n.health.clone())
    }

    /// Get all unhealthy nodes.
    pub fn unhealthy_nodes(&self) -> Vec<HealableNode> {
        lock(&self.nodes)
            .values()
            .filter(|n| n.needs_healing())
            .cloned()
            .collect()
    }

    /// Get healing event log.
    pub fn get_healing_log(&self) -> Vec<HealingEvent> {
        lock(&self.healing_log).clone()
    }

    fn log_event(&self, event: HealingEvent) {
        lock(&self.healing_log).push(event);
    }

    /// Clear healing log.
    pub fn clear_log(&self) {
        lock(&self.healing_log).clear();
    }
}

impl Default for SelfHealingManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Event logged during healing operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealingEvent {
    pub timestamp: DateTime<Utc>,
    pub node_id: Uuid,
    pub old_health: NodeHealth,
    pub new_health: NodeHealth,
    pub action_taken: Option<RecoveryAction>,
}

// ============================================================================
// 2. Auto-Scaling Based on Load
// ============================================================================

/// Load metrics for a node or cluster.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadMetrics {
    /// CPU utilization (0.0 - 1.0)
    pub cpu: f64,
    /// Memory utilization (0.0 - 1.0)
    pub memory: f64,
    /// Request rate (requests per second)
    pub request_rate: f64,
    /// Average response time in milliseconds
    pub response_time_ms: f64,
    /// Error rate (0.0 - 1.0)
    pub error_rate: f64,
    /// Timestamp of measurement
    pub timestamp: DateTime<Utc>,
}

impl LoadMetrics {
    /// Creates a new load metrics snapshot.
    pub fn new(
        cpu: f64,
        memory: f64,
        request_rate: f64,
        response_time_ms: f64,
        error_rate: f64,
    ) -> Self {
        Self {
            cpu,
            memory,
            request_rate,
            response_time_ms,
            error_rate,
            timestamp: Utc::now(),
        }
    }

    /// Calculate overall load score (0.0 - 1.0).
    pub fn load_score(&self) -> f64 {
        // Take max of CPU and memory, adjusted by error rate
        let base_load = self.cpu.max(self.memory);
        (base_load + self.error_rate * 0.2).clamp(0.0, 1.0)
    }

    /// Check if metrics indicate high load.
    pub fn is_high_load(&self) -> bool {
        self.load_score() > 0.8
    }

    /// Check if metrics indicate low load.
    pub fn is_low_load(&self) -> bool {
        self.load_score() < 0.3
    }
}

/// Scaling policy configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScalingPolicy {
    /// Minimum number of nodes
    pub min_nodes: usize,
    /// Maximum number of nodes
    pub max_nodes: usize,
    /// Target CPU utilization
    pub target_cpu: f64,
    /// Target memory utilization
    pub target_memory: f64,
    /// Scale up threshold
    pub scale_up_threshold: f64,
    /// Scale down threshold
    pub scale_down_threshold: f64,
    /// Cooldown period between scaling actions (seconds)
    pub cooldown_seconds: i64,
}

impl ScalingPolicy {
    /// Creates a default scaling policy.
    pub fn default_policy() -> Self {
        Self {
            min_nodes: 2,
            max_nodes: 10,
            target_cpu: 0.7,
            target_memory: 0.7,
            scale_up_threshold: 0.8,
            scale_down_threshold: 0.3,
            cooldown_seconds: 300, // 5 minutes
        }
    }

    /// Creates a conservative policy (slower to scale).
    pub fn conservative() -> Self {
        Self {
            min_nodes: 3,
            max_nodes: 8,
            target_cpu: 0.6,
            target_memory: 0.6,
            scale_up_threshold: 0.85,
            scale_down_threshold: 0.2,
            cooldown_seconds: 600, // 10 minutes
        }
    }

    /// Creates an aggressive policy (faster to scale).
    pub fn aggressive() -> Self {
        Self {
            min_nodes: 1,
            max_nodes: 20,
            target_cpu: 0.75,
            target_memory: 0.75,
            scale_up_threshold: 0.7,
            scale_down_threshold: 0.4,
            cooldown_seconds: 120, // 2 minutes
        }
    }
}

/// Auto-scaling decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScalingDecision {
    /// Scale up by specified number of nodes
    ScaleUp(usize),
    /// Scale down by specified number of nodes
    ScaleDown(usize),
    /// No scaling needed
    NoChange,
    /// Scaling prevented by cooldown period
    InCooldown,
    /// At minimum or maximum capacity
    AtLimit,
}

/// Auto-scaling manager.
///
/// Decisions come from [`AutoScaler::evaluate`]; they take effect through a
/// [`ScalingBackend`] ([`AutoScaler::with_backend`], e.g.
/// [`KubernetesScaling`]), and the node count is the one the backend
/// reports.
#[derive(Debug, Clone)]
pub struct AutoScaler {
    policy: Arc<Mutex<ScalingPolicy>>,
    current_nodes: Arc<Mutex<usize>>,
    last_scaling_action: Arc<Mutex<Option<DateTime<Utc>>>>,
    scaling_history: Arc<Mutex<Vec<ScalingEvent>>>,
    platform: Arc<Mutex<ScalerPlatform>>,
}

#[derive(Debug)]
struct ScalerPlatform {
    backend: Option<Arc<dyn ScalingBackend>>,
    clock: Arc<dyn Clock>,
}

impl AutoScaler {
    /// Creates a new auto-scaler with a policy.
    pub fn new(policy: ScalingPolicy) -> Self {
        let min_nodes = policy.min_nodes;
        Self {
            policy: Arc::new(Mutex::new(policy)),
            current_nodes: Arc::new(Mutex::new(min_nodes)),
            last_scaling_action: Arc::new(Mutex::new(None)),
            scaling_history: Arc::new(Mutex::new(Vec::new())),
            platform: Arc::new(Mutex::new(ScalerPlatform {
                backend: None,
                clock: Arc::new(SystemClock),
            })),
        }
    }

    /// Scales through `backend`.
    #[must_use]
    pub fn with_backend(self, backend: Arc<dyn ScalingBackend>) -> Self {
        lock(&self.platform).backend = Some(backend);
        self
    }

    /// Takes time (cooldown, history) from `clock`.
    #[must_use]
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        lock(&self.platform).clock = clock;
        self
    }

    fn now(&self) -> DateTime<Utc> {
        lock(&self.platform).clock.now()
    }

    fn backend(&self) -> ServiceResult<Arc<dyn ScalingBackend>> {
        lock(&self.platform).backend.clone().ok_or_else(|| {
            ServiceError::not_configured("scaling backend (AutoScaler::with_backend)")
        })
    }

    /// Reads the node count from the backend and records it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a backend; the backend's
    /// error otherwise.
    pub fn sync_from_backend(&self) -> ServiceResult<usize> {
        let nodes = self.backend()?.current_nodes()?;
        *lock(&self.current_nodes) = nodes;
        Ok(nodes)
    }

    /// Evaluate metrics and make scaling decision.
    pub fn evaluate(&self, metrics: &LoadMetrics) -> ScalingDecision {
        let now = self.now();
        let policy = lock(&self.policy);
        let current = *lock(&self.current_nodes);
        let last_action = *lock(&self.last_scaling_action);

        // Check cooldown
        if let Some(last) = last_action {
            let elapsed = (now - last).num_seconds();
            if elapsed < policy.cooldown_seconds {
                return ScalingDecision::InCooldown;
            }
        }

        let load_score = metrics.load_score();

        // Decide scaling action
        if load_score > policy.scale_up_threshold {
            if current >= policy.max_nodes {
                return ScalingDecision::AtLimit;
            }
            let scale_count = ((load_score - policy.target_cpu) * current as f64).ceil() as usize;
            ScalingDecision::ScaleUp(scale_count.max(1))
        } else if load_score < policy.scale_down_threshold {
            if current <= policy.min_nodes {
                return ScalingDecision::AtLimit;
            }
            let scale_count = ((policy.target_cpu - load_score) * current as f64).ceil() as usize;
            ScalingDecision::ScaleDown(scale_count.max(1))
        } else {
            ScalingDecision::NoChange
        }
    }

    /// Applies a scaling decision through the backend; returns the node
    /// count afterwards, or the unchanged count when nothing could be
    /// scaled (no backend, or the backend failed).
    #[deprecated(
        since = "0.1.7",
        note = "it cannot report a failed or unconfigured backend; use try_apply_scaling"
    )]
    pub fn apply_scaling(&self, decision: ScalingDecision) -> usize {
        self.try_apply_scaling(decision)
            .unwrap_or_else(|_| self.current_node_count())
    }

    /// Applies a scaling decision: the target is the current count plus or
    /// minus the decision, kept within the policy's limits; the backend is
    /// asked for it, and the count the backend reports is recorded (with a
    /// history entry and the start of the cooldown) and returned.
    /// Decisions that change nothing do not contact the backend.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a backend; the backend's
    /// error otherwise. The recorded count is unchanged then.
    pub fn try_apply_scaling(&self, decision: ScalingDecision) -> ServiceResult<usize> {
        let old_count = *lock(&self.current_nodes);
        let target = {
            let policy = lock(&self.policy);
            match decision {
                ScalingDecision::ScaleUp(n) => old_count
                    .saturating_add(n)
                    .min(policy.max_nodes)
                    .max(policy.min_nodes),
                ScalingDecision::ScaleDown(n) => old_count
                    .saturating_sub(n)
                    .max(policy.min_nodes)
                    .min(policy.max_nodes),
                _ => old_count,
            }
        };
        if target == old_count {
            return Ok(old_count);
        }
        let new_count = self.backend()?.scale_to(target)?;
        let now = self.now();
        *lock(&self.current_nodes) = new_count;
        *lock(&self.last_scaling_action) = Some(now);
        lock(&self.scaling_history).push(ScalingEvent {
            timestamp: now,
            old_node_count: old_count,
            new_node_count: new_count,
            decision,
        });
        Ok(new_count)
    }

    /// Get current node count.
    pub fn current_node_count(&self) -> usize {
        *lock(&self.current_nodes)
    }

    /// Get scaling history.
    pub fn scaling_history(&self) -> Vec<ScalingEvent> {
        lock(&self.scaling_history).clone()
    }

    /// Update scaling policy.
    pub fn update_policy(&self, policy: ScalingPolicy) {
        *lock(&self.policy) = policy;
    }
}

/// Event logged during scaling operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScalingEvent {
    pub timestamp: DateTime<Utc>,
    pub old_node_count: usize,
    pub new_node_count: usize,
    pub decision: ScalingDecision,
}

// ============================================================================
// 3. Predictive Capacity Planning
// ============================================================================

/// Historical capacity data point.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapacityDataPoint {
    pub timestamp: DateTime<Utc>,
    pub node_count: usize,
    pub total_requests: u64,
    pub average_load: f64,
    pub peak_load: f64,
}

/// Capacity prediction result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapacityPrediction {
    /// Predicted timestamp
    pub for_timestamp: DateTime<Utc>,
    /// Predicted required nodes
    pub predicted_nodes: usize,
    /// Predicted load
    pub predicted_load: f64,
    /// Confidence level (0.0 - 1.0)
    pub confidence: f64,
    /// Trend direction
    pub trend: Trend,
}

/// Capacity trend direction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trend {
    Increasing,
    Decreasing,
    Stable,
}

/// Predictive capacity planner: least-squares regression of the recorded
/// load on time, with Student-t prediction intervals (see
/// [`CapacityPlanner::forecast`]).
#[derive(Debug, Clone)]
pub struct CapacityPlanner {
    history: Arc<Mutex<VecDeque<CapacityDataPoint>>>,
    max_history: usize,
    settings: Arc<Mutex<PlannerSettings>>,
}

#[derive(Debug)]
struct PlannerSettings {
    clock: Arc<dyn Clock>,
    forecast: capacity::ForecastSettings,
}

impl CapacityPlanner {
    /// Creates a new capacity planner.
    pub fn new() -> Self {
        Self {
            history: Arc::new(Mutex::new(VecDeque::new())),
            max_history: 1000,
            settings: Arc::new(Mutex::new(PlannerSettings {
                clock: Arc::new(SystemClock),
                forecast: capacity::ForecastSettings::default(),
            })),
        }
    }

    /// Takes "now" (the origin of `hours_ahead`) from `clock`.
    #[must_use]
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        lock(&self.settings).clock = clock;
        self
    }

    /// Sets the half-width, in load units, of the band whose probability
    /// [`CapacityPrediction::confidence`] reports (default
    /// [`DEFAULT_LOAD_TOLERANCE`]). Non-positive or non-finite values are
    /// ignored.
    #[must_use]
    pub fn with_load_tolerance(self, tolerance: f64) -> Self {
        if tolerance.is_finite() && tolerance > 0.0 {
            lock(&self.settings).forecast.tolerance = tolerance;
        }
        self
    }

    /// Sets the utilisation per node the forecast node count aims at
    /// (default [`DEFAULT_TARGET_UTILIZATION`]). Values outside (0, 1] are
    /// ignored.
    #[must_use]
    pub fn with_target_utilization(self, utilization: f64) -> Self {
        if utilization > 0.0 && utilization <= 1.0 {
            lock(&self.settings).forecast.target_utilization = utilization;
        }
        self
    }

    /// Record a capacity data point.
    pub fn record(&self, data_point: CapacityDataPoint) {
        let mut history = lock(&self.history);
        history.push_back(data_point);

        if history.len() > self.max_history {
            history.pop_front();
        }
    }

    /// Predict capacity needs `hours_ahead` hours from now: the
    /// [`CapacityForecast::prediction`] of [`CapacityPlanner::forecast`].
    pub fn predict(&self, hours_ahead: i64) -> Option<CapacityPrediction> {
        self.forecast(hours_ahead).map(|f| f.prediction)
    }

    /// Forecasts the load `hours_ahead` hours from now by ordinary least
    /// squares over the most recent [`CAPACITY_REGRESSION_WINDOW`]
    /// observations (by timestamp, whatever the order they were recorded
    /// in), with the 95 % prediction interval, the t test of the trend and
    /// the node count for the target utilisation.
    ///
    /// `None` with fewer than [`MIN_CAPACITY_SAMPLES`] observations with a
    /// finite load, when they all share one timestamp, or when the forecast
    /// time cannot be represented.
    pub fn forecast(&self, hours_ahead: i64) -> Option<CapacityForecast> {
        let (now, settings) = {
            let settings = lock(&self.settings);
            (settings.clock.now(), settings.forecast)
        };
        let mut history: Vec<CapacityDataPoint> = lock(&self.history).iter().cloned().collect();
        history.sort_by_key(|p| p.timestamp);
        capacity::forecast(&history, now, hours_ahead, settings)
    }

    /// Get historical data points.
    pub fn get_history(&self) -> Vec<CapacityDataPoint> {
        lock(&self.history).iter().cloned().collect()
    }

    /// Calculate capacity utilization over time.
    pub fn utilization_stats(&self) -> CapacityStats {
        let history = lock(&self.history);

        if history.is_empty() {
            return CapacityStats::default();
        }

        let loads: Vec<f64> = history.iter().map(|d| d.average_load).collect();
        let avg = loads.iter().sum::<f64>() / loads.len() as f64;
        let max = loads.iter().cloned().fold(0.0f64, f64::max);
        let min = loads.iter().cloned().fold(1.0f64, f64::min);

        CapacityStats {
            average_utilization: avg,
            peak_utilization: max,
            minimum_utilization: min,
            data_points: history.len(),
        }
    }
}

impl Default for CapacityPlanner {
    fn default() -> Self {
        Self::new()
    }
}

/// Capacity utilization statistics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CapacityStats {
    pub average_utilization: f64,
    pub peak_utilization: f64,
    pub minimum_utilization: f64,
    pub data_points: usize,
}

// ============================================================================
// 4. Automated Backup Verification
// ============================================================================

/// Backup verification result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupVerification {
    pub backup_id: Uuid,
    pub verified_at: DateTime<Utc>,
    pub integrity_check: bool,
    pub completeness_check: bool,
    pub restoration_test: bool,
    pub errors: Vec<String>,
}

impl BackupVerification {
    /// Check if backup passed all verifications.
    pub fn is_valid(&self) -> bool {
        self.integrity_check
            && self.completeness_check
            && self.restoration_test
            && self.errors.is_empty()
    }

    /// Get verification score (0.0 - 1.0).
    pub fn score(&self) -> f64 {
        let mut score = 0.0;
        if self.integrity_check {
            score += 0.4;
        }
        if self.completeness_check {
            score += 0.3;
        }
        if self.restoration_test {
            score += 0.3;
        }
        score
    }
}

/// Backup metadata for verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupMetadata {
    pub backup_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub size_bytes: u64,
    pub checksum: String,
    pub record_count: usize,
}

impl BackupMetadata {
    /// Creates new backup metadata.
    pub fn new(size_bytes: u64, checksum: String, record_count: usize) -> Self {
        Self {
            backup_id: Uuid::new_v4(),
            created_at: Utc::now(),
            size_bytes,
            checksum,
            record_count,
        }
    }
}

/// Automated backup verifier.
#[derive(Debug, Clone)]
pub struct BackupVerifier {
    verifications: Arc<Mutex<HashMap<Uuid, BackupVerification>>>,
    clock: Arc<Mutex<Arc<dyn Clock>>>,
}

impl BackupVerifier {
    /// Creates a new backup verifier.
    pub fn new() -> Self {
        Self {
            verifications: Arc::new(Mutex::new(HashMap::new())),
            clock: Arc::new(Mutex::new(Arc::new(SystemClock))),
        }
    }

    /// Records a verification from a checksum and a record count the
    /// caller computed itself.
    ///
    /// Nothing is restored here, so `restoration_test` is `false` and the
    /// verification is never valid: use [`BackupVerifier::verify_backup_bytes`],
    /// which checks the bytes and restores them.
    #[deprecated(
        since = "0.1.7",
        note = "it cannot test restoration; use verify_backup_bytes with the backup's bytes"
    )]
    pub fn verify_backup(
        &self,
        metadata: &BackupMetadata,
        actual_checksum: String,
        actual_records: usize,
    ) -> BackupVerification {
        let mut errors = Vec::new();

        let integrity_check = metadata.checksum == actual_checksum;
        if !integrity_check {
            errors.push(format!(
                "Checksum mismatch: expected {}, got {}",
                metadata.checksum, actual_checksum
            ));
        }

        let completeness_check = metadata.record_count == actual_records;
        if !completeness_check {
            errors.push(format!(
                "Record count mismatch: expected {}, got {}",
                metadata.record_count, actual_records
            ));
        }
        errors.push("Restoration not tested: verify_backup_bytes restores the backup".to_string());

        self.store(BackupVerification {
            backup_id: metadata.backup_id,
            verified_at: Utc::now(),
            integrity_check,
            completeness_check,
            restoration_test: false,
            errors,
        })
    }

    /// Verifies the bytes of a registry backup against `metadata`: the
    /// size and SHA-256 checksum, a restoration into a fresh registry with
    /// every statute compared by content digest (and against `manifest`
    /// when given), and the record counts. See [`backup_checksum`] and
    /// [`BackupManifest`] for what to record when the backup is made.
    pub fn verify_backup_bytes(
        &self,
        metadata: &BackupMetadata,
        bytes: &[u8],
        manifest: Option<&BackupManifest>,
    ) -> BackupVerification {
        let findings = backup::verify(
            metadata.size_bytes,
            &metadata.checksum,
            metadata.record_count,
            bytes,
            manifest,
        );
        let verified_at = lock(&self.clock).now();
        self.store(BackupVerification {
            backup_id: metadata.backup_id,
            verified_at,
            integrity_check: findings.integrity,
            completeness_check: findings.complete,
            restoration_test: findings.restored,
            errors: findings.errors,
        })
    }

    /// Takes verification times from `clock`.
    #[must_use]
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        *lock(&self.clock) = clock;
        self
    }

    fn store(&self, verification: BackupVerification) -> BackupVerification {
        lock(&self.verifications).insert(verification.backup_id, verification.clone());
        verification
    }

    /// Get verification result for a backup.
    pub fn get_verification(&self, backup_id: Uuid) -> Option<BackupVerification> {
        lock(&self.verifications).get(&backup_id).cloned()
    }

    /// Get all verifications.
    pub fn get_all_verifications(&self) -> Vec<BackupVerification> {
        lock(&self.verifications).values().cloned().collect()
    }

    /// Get failed verifications.
    pub fn failed_verifications(&self) -> Vec<BackupVerification> {
        lock(&self.verifications)
            .values()
            .filter(|v| !v.is_valid())
            .cloned()
            .collect()
    }

    /// Calculate overall backup health.
    pub fn backup_health_score(&self) -> f64 {
        let verifications = lock(&self.verifications);
        if verifications.is_empty() {
            return 0.0;
        }

        let total_score: f64 = verifications.values().map(|v| v.score()).sum();
        total_score / verifications.len() as f64
    }
}

impl Default for BackupVerifier {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// 5. Anomaly-Based Intrusion Detection
// ============================================================================

/// Security event for anomaly detection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityEvent {
    pub timestamp: DateTime<Utc>,
    pub event_type: SecurityEventType,
    pub source_ip: String,
    pub user_id: Option<String>,
    pub resource: String,
    pub details: String,
}

/// Type of security event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityEventType {
    LoginAttempt,
    FailedLogin,
    UnauthorizedAccess,
    DataExfiltration,
    AnomalousQuery,
    RateLimitExceeded,
    SuspiciousPattern,
}

impl SecurityEventType {
    /// Get base threat score for this event type.
    pub fn base_threat_score(&self) -> f64 {
        match self {
            SecurityEventType::LoginAttempt => 0.1,
            SecurityEventType::FailedLogin => 0.3,
            SecurityEventType::UnauthorizedAccess => 0.7,
            SecurityEventType::DataExfiltration => 0.9,
            SecurityEventType::AnomalousQuery => 0.5,
            SecurityEventType::RateLimitExceeded => 0.4,
            SecurityEventType::SuspiciousPattern => 0.6,
        }
    }
}

/// Anomaly detection result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnomalyDetection {
    pub event: SecurityEvent,
    pub is_anomaly: bool,
    pub threat_score: f64,
    pub confidence: f64,
    pub reason: String,
}

impl AnomalyDetection {
    /// Check if this is a high-threat anomaly.
    pub fn is_high_threat(&self) -> bool {
        self.is_anomaly && self.threat_score > 0.7
    }

    /// Check if this requires immediate action.
    pub fn requires_action(&self) -> bool {
        self.is_high_threat() && self.confidence > 0.8
    }
}

/// Anomaly-based intrusion detector.
///
/// Each user is judged against a baseline learnt from that user's own
/// earlier events (hours of the day, pace of access); failed-login bursts
/// per address and rate-limit reports are counted directly. The rules, the
/// thresholds and the meaning of [`AnomalyDetection::confidence`] are
/// listed in [`MIN_BASELINE_EVENTS`] and the constants beside it: a
/// judgement from a baseline of n events has confidence n / (n + 20), a
/// counted fact confidence 1, and an event nothing was judged about the
/// weight of the baseline it was compared with (0 for an unknown user).
#[derive(Debug, Clone)]
pub struct IntrusionDetector {
    events: Arc<Mutex<VecDeque<SecurityEvent>>>,
    anomalies: Arc<Mutex<Vec<AnomalyDetection>>>,
    max_events: usize,
    baselines: Arc<Mutex<intrusion::Baselines>>,
}

impl IntrusionDetector {
    /// Creates a new intrusion detector.
    pub fn new() -> Self {
        Self {
            events: Arc::new(Mutex::new(VecDeque::new())),
            anomalies: Arc::new(Mutex::new(Vec::new())),
            max_events: 10000,
            baselines: Arc::new(Mutex::new(intrusion::Baselines::default())),
        }
    }

    /// Record a security event and detect anomalies. Always returns a
    /// detection (`Some`); an event that is not anomalous is learnt into
    /// its user's baseline.
    pub fn record_event(&self, event: SecurityEvent) -> Option<AnomalyDetection> {
        let mut events = lock(&self.events);
        let detection = lock(&self.baselines).assess(&event, &events);

        events.push_back(event);
        if events.len() > self.max_events {
            events.pop_front();
        }

        if detection.is_anomaly {
            lock(&self.anomalies).push(detection.clone());
        }

        Some(detection)
    }

    /// Events learnt into the baseline of `user` (anomalies are not
    /// learnt).
    #[must_use]
    pub fn baseline_size(&self, user: &str) -> usize {
        lock(&self.baselines).events_of(user)
    }

    /// Get all detected anomalies.
    pub fn get_anomalies(&self) -> Vec<AnomalyDetection> {
        lock(&self.anomalies).clone()
    }

    /// Get high-threat anomalies.
    pub fn high_threat_anomalies(&self) -> Vec<AnomalyDetection> {
        lock(&self.anomalies)
            .iter()
            .filter(|a| a.is_high_threat())
            .cloned()
            .collect()
    }

    /// Get anomalies requiring immediate action.
    pub fn actionable_anomalies(&self) -> Vec<AnomalyDetection> {
        lock(&self.anomalies)
            .iter()
            .filter(|a| a.requires_action())
            .cloned()
            .collect()
    }

    /// Calculate overall security score (0.0 - 1.0, higher is safer).
    pub fn security_score(&self) -> f64 {
        let anomalies = lock(&self.anomalies);
        if anomalies.is_empty() {
            return 1.0;
        }

        let recent: Vec<_> = anomalies.iter().rev().take(100).collect();
        let avg_threat = recent.iter().map(|a| a.threat_score).sum::<f64>() / recent.len() as f64;

        1.0 - avg_threat
    }

    /// Clear old anomalies.
    pub fn clear_old_anomalies(&self, days: i64) {
        let cutoff = crate::time_util::sub(Utc::now(), crate::time_util::days(days));
        lock(&self.anomalies).retain(|a| a.event.timestamp > cutoff);
    }
}

impl Default for IntrusionDetector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    #[test]
    fn test_healable_node_creation() {
        let node = HealableNode::new(Uuid::new_v4());
        assert_eq!(node.health, NodeHealth::Healthy);
        assert_eq!(node.failure_count, 0);
        assert!(!node.needs_healing());
    }

    #[test]
    fn test_node_health_degradation() {
        let mut node = HealableNode::new(Uuid::new_v4());

        node.report_health(false, Some("Connection timeout".to_string()));
        assert_eq!(node.health, NodeHealth::Degraded);
        assert_eq!(node.failure_count, 1);

        node.report_health(false, None);
        node.report_health(false, None);
        assert_eq!(node.health, NodeHealth::Failed);
        assert!(node.needs_healing());
    }

    #[test]
    fn test_node_recovery() {
        let mut node = HealableNode::new(Uuid::new_v4());
        node.failure_count = 2;
        node.health = NodeHealth::Degraded;

        let action = node.attempt_recovery();
        assert_eq!(action, RecoveryAction::SoftRestart);
        assert_eq!(node.health, NodeHealth::Recovering);

        node.report_health(true, None);
        assert_eq!(node.health, NodeHealth::Healthy);
        assert_eq!(node.failure_count, 0);
    }

    #[test]
    fn test_self_healing_manager() {
        let manager = SelfHealingManager::new();
        let node_id = Uuid::new_v4();
        let node = HealableNode::new(node_id);

        manager.register_node(node);
        manager.report_health(node_id, false, Some("Error".to_string()));
        manager.report_health(node_id, false, None);
        manager.report_health(node_id, false, None);

        assert_eq!(manager.unhealthy_nodes().len(), 1);

        // Planned, but nothing runs without an executor.
        assert_eq!(
            manager.plan_recovery(),
            vec![(node_id, RecoveryAction::HardRestart)]
        );
        assert!(
            manager
                .try_heal_nodes()
                .is_err_and(|e| e.is_not_configured())
        );
        assert_eq!(manager.get_node_health(node_id), Some(NodeHealth::Failed));
    }

    #[test]
    fn test_load_metrics() {
        let metrics = LoadMetrics::new(0.8, 0.7, 1000.0, 50.0, 0.01);
        assert!(metrics.is_high_load());
        assert!(!metrics.is_low_load());

        let low_metrics = LoadMetrics::new(0.2, 0.1, 100.0, 10.0, 0.0);
        assert!(low_metrics.is_low_load());
    }

    #[test]
    fn test_auto_scaler_scale_up() {
        let policy = ScalingPolicy::default_policy();
        let scaler = AutoScaler::new(policy);

        let high_load = LoadMetrics::new(0.9, 0.85, 5000.0, 100.0, 0.02);
        let decision = scaler.evaluate(&high_load);

        assert!(matches!(decision, ScalingDecision::ScaleUp(_)));

        // Without a backend nothing is scaled.
        let refused = scaler.try_apply_scaling(decision);
        assert!(refused.is_err_and(|e| e.is_not_configured()));
        assert_eq!(scaler.current_node_count(), 2);
    }

    #[test]
    fn test_auto_scaler_scale_down() {
        let policy = ScalingPolicy::default_policy();
        let scaler = AutoScaler::new(policy);
        *scaler.current_nodes.lock().unwrap() = 5;

        let low_load = LoadMetrics::new(0.2, 0.1, 100.0, 10.0, 0.0);
        let decision = scaler.evaluate(&low_load);

        assert!(matches!(decision, ScalingDecision::ScaleDown(_)));
    }

    #[test]
    fn test_capacity_planner() {
        let planner = CapacityPlanner::new();

        for i in 0..20 {
            planner.record(CapacityDataPoint {
                timestamp: Utc::now() - Duration::hours(20 - i),
                node_count: 3 + i as usize / 5,
                total_requests: (1000 * (i + 1)) as u64,
                average_load: 0.5 + (i as f64 * 0.01),
                peak_load: 0.7 + (i as f64 * 0.01),
            });
        }

        let prediction = planner.predict(24);
        assert!(prediction.is_some());

        let stats = planner.utilization_stats();
        assert!(stats.average_utilization > 0.0);
    }

    #[test]
    #[allow(deprecated)]
    fn test_backup_verification() {
        let verifier = BackupVerifier::new();
        let metadata = BackupMetadata::new(1024, "abc123".to_string(), 100);

        // Matching numbers, but nothing was restored.
        let verification = verifier.verify_backup(&metadata, "abc123".to_string(), 100);
        assert!(!verification.restoration_test);
        assert!(!verification.is_valid());
        assert!((verification.score() - 0.7).abs() < 1e-12);

        let failed = verifier.verify_backup(&metadata, "wrong".to_string(), 100);
        assert!(!failed.is_valid());
    }

    #[test]
    fn test_intrusion_detector() {
        let detector = IntrusionDetector::new();

        let event = SecurityEvent {
            timestamp: Utc::now(),
            event_type: SecurityEventType::FailedLogin,
            source_ip: "192.168.1.1".to_string(),
            user_id: Some("user1".to_string()),
            resource: "/login".to_string(),
            details: "Invalid password".to_string(),
        };

        // Record multiple failed logins
        for _ in 0..10 {
            detector.record_event(event.clone());
        }

        let anomalies = detector.get_anomalies();
        assert!(!anomalies.is_empty());
    }

    #[test]
    fn test_security_event_threat_scores() {
        assert_eq!(SecurityEventType::LoginAttempt.base_threat_score(), 0.1);
        assert_eq!(SecurityEventType::DataExfiltration.base_threat_score(), 0.9);
    }

    #[test]
    fn test_scaling_cooldown() {
        let policy = ScalingPolicy::default_policy();
        let at = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let scaler =
            AutoScaler::new(policy).with_clock(Arc::new(legalis_core::clock::FixedClock::new(at)));

        let high_load = LoadMetrics::new(0.9, 0.85, 5000.0, 100.0, 0.02);

        *scaler.last_scaling_action.lock().unwrap() = Some(at - Duration::seconds(10));

        // Immediate second evaluation should be in cooldown
        let decision2 = scaler.evaluate(&high_load);
        assert_eq!(decision2, ScalingDecision::InCooldown);
    }

    #[test]
    fn test_healing_event_log() {
        let manager = SelfHealingManager::new();
        let node_id = Uuid::new_v4();
        let node = HealableNode::new(node_id);

        manager.register_node(node);
        manager.report_health(node_id, false, Some("Error".to_string()));

        let log = manager.get_healing_log();
        assert!(!log.is_empty());

        manager.clear_log();
        assert!(manager.get_healing_log().is_empty());
    }

    #[test]
    fn test_capacity_prediction_trend() {
        let planner = CapacityPlanner::new();

        // Record increasing load
        for i in 0..50 {
            planner.record(CapacityDataPoint {
                timestamp: Utc::now() - Duration::hours(50 - i),
                node_count: 3,
                total_requests: (1000 * (i + 1)) as u64,
                average_load: 0.3 + (i as f64 * 0.01),
                peak_load: 0.5 + (i as f64 * 0.01),
            });
        }

        let prediction = planner.predict(24).unwrap();
        assert_eq!(prediction.trend, Trend::Increasing);
    }

    #[test]
    #[allow(deprecated)]
    fn test_backup_health_score() {
        let verifier = BackupVerifier::new();

        let good = BackupMetadata::new(1024, "abc".to_string(), 100);
        verifier.verify_backup(&good, "abc".to_string(), 100);

        let bad = BackupMetadata::new(1024, "xyz".to_string(), 100);
        verifier.verify_backup(&bad, "wrong".to_string(), 50);

        let score = verifier.backup_health_score();
        assert!(score > 0.0 && score < 1.0);
    }

    #[test]
    fn test_anomaly_detection_rapid_access() {
        let detector = IntrusionDetector::new();

        let event1 = SecurityEvent {
            timestamp: Utc::now(),
            event_type: SecurityEventType::LoginAttempt,
            source_ip: "192.168.1.1".to_string(),
            user_id: Some("user1".to_string()),
            resource: "/api/data".to_string(),
            details: "Access".to_string(),
        };

        detector.record_event(event1.clone());

        let event2 = SecurityEvent {
            timestamp: Utc::now(),
            ..event1
        };

        let detection = detector.record_event(event2);
        assert!(detection.is_some());
    }

    #[test]
    fn test_scaling_policy_variants() {
        let conservative = ScalingPolicy::conservative();
        assert_eq!(conservative.min_nodes, 3);
        assert!(conservative.cooldown_seconds > 300);

        let aggressive = ScalingPolicy::aggressive();
        assert_eq!(aggressive.min_nodes, 1);
        assert!(aggressive.cooldown_seconds < 300);
    }

    #[test]
    fn test_max_recovery_attempts() {
        let mut node = HealableNode::new(Uuid::new_v4());
        node.max_recovery_attempts = 2;
        node.failure_count = 5;
        node.health = NodeHealth::Failed;

        node.attempt_recovery();
        node.attempt_recovery();
        let action = node.attempt_recovery();

        assert_eq!(action, RecoveryAction::RequiresManualIntervention);
    }

    #[test]
    fn test_security_score_calculation() {
        let detector = IntrusionDetector::new();

        // Initially should be perfect
        assert_eq!(detector.security_score(), 1.0);

        // Add some failed login events to trigger anomaly detection
        for _ in 0..10 {
            detector.record_event(SecurityEvent {
                timestamp: Utc::now(),
                event_type: SecurityEventType::FailedLogin,
                source_ip: "192.168.1.1".to_string(),
                user_id: Some("user1".to_string()),
                resource: "/login".to_string(),
                details: "Failed login".to_string(),
            });
        }

        let score = detector.security_score();
        assert!(score < 1.0 && score > 0.0);
    }
}
