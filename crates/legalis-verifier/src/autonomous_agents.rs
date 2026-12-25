//! Verification agents that choose how to verify and learn from the result.
//!
//! [`AutonomousAgent::run`] verifies a set of statutes with a
//! [`StatuteVerifier`](crate::StatuteVerifier) and records what happened:
//!
//! - **Strategies** ([`learning`]): the strategy decides the order in which
//!   the checks run (the verdict never depends on it); the agent picks the
//!   next strategy with UCB1 from the rewards of earlier runs.
//! - **Proof heuristics**: small linear models over statute features,
//!   trained on the real outcome of each statute's checks.
//! - **Abstraction refinement** ([`cegar`]): counterexample-guided
//!   abstraction refinement on "can the statute apply?", with exact
//!   concretisation and unsatisfiable-core lemmas.
//! - **Goal decomposition** ([`goals`]): "the statute passes the checks"
//!   split into goals that exact checks discharge.
//! - **Meta-verification** ([`meta`]): differential testing of the
//!   verifier's decisions against brute-force evaluation and CEGAR, and a
//!   reference-cycle check of the corpus. It gives evidence, not a proof.
//!
//! "Proven" in this module means "decided yes by the exact procedures of
//! [`crate::checks`]", not a kernel-checked proof.
//!
//! # Example
//!
//! ```
//! use legalis_verifier::autonomous_agents::{AutonomousAgent, AgentConfig};
//! use legalis_core::Statute;
//!
//! let config = AgentConfig::default();
//! let mut agent = AutonomousAgent::with_seed(config, 7);
//!
//! let statutes: Vec<Statute> = vec![]; // Your statutes here
//! let result = agent.verify_with_learning(&statutes);
//! println!("{} refinements, success: {}", result.iterations, result.success);
//! ```

pub mod cegar;
pub mod goals;
pub mod learning;
pub mod meta;

pub use cegar::{CegarRun, CegarVerdict, Literal, run_cegar};
pub use learning::{AgentRun, ApplicabilityDecider};
pub use meta::{BruteForce, MetaEvidence, brute_force_can_apply, meta_verify};

use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::sim_rng::SimRng;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Verification strategy that can be learned and improved
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationStrategy {
    /// Strategy identifier
    pub id: String,
    /// Strategy name
    pub name: String,
    /// Priority score (higher = better)
    pub priority: f64,
    /// Success rate from history
    pub success_rate: f64,
    /// Average time to complete (ms)
    pub avg_time_ms: u64,
    /// Number of times used
    pub usage_count: usize,
    /// Strategy type
    pub strategy_type: StrategyType,
    /// Parameters for this strategy
    pub parameters: HashMap<String, f64>,
}

/// Types of verification strategies
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StrategyType {
    /// Depth-first exploration
    DepthFirst,
    /// Breadth-first exploration
    BreadthFirst,
    /// Heuristic-guided search
    HeuristicGuided,
    /// Random exploration
    Random,
    /// Reinforcement learning based
    ReinforcementLearning,
    /// Evolutionary algorithm
    Evolutionary,
}

impl VerificationStrategy {
    /// Create a new verification strategy
    pub fn new(name: String, strategy_type: StrategyType) -> Self {
        Self {
            id: format!("strat-{}", uuid::Uuid::new_v4()),
            name,
            priority: 1.0,
            success_rate: 0.5,
            avg_time_ms: 1000,
            usage_count: 0,
            strategy_type,
            parameters: HashMap::new(),
        }
    }

    /// Update strategy performance metrics
    pub fn update_metrics(&mut self, success: bool, time_ms: u64) {
        self.usage_count += 1;

        // Update success rate with exponential moving average
        let alpha = 0.1;
        let new_success = if success { 1.0 } else { 0.0 };
        self.success_rate = alpha * new_success + (1.0 - alpha) * self.success_rate;

        // Update average time
        self.avg_time_ms = ((self.avg_time_ms as f64 * (self.usage_count - 1) as f64
            + time_ms as f64)
            / self.usage_count as f64) as u64;

        // Update priority based on success rate and time
        self.priority = self.success_rate / (1.0 + self.avg_time_ms as f64 / 1000.0);
    }

    /// Calculate expected utility of this strategy
    pub fn expected_utility(&self) -> f64 {
        self.priority * (1.0 + self.usage_count as f64).ln()
    }
}

/// Proof heuristic for guiding verification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProofHeuristic {
    /// Heuristic identifier
    pub id: String,
    /// Heuristic description
    pub description: String,
    /// Feature weights for decision making
    pub feature_weights: Vec<f64>,
    /// Bias term
    pub bias: f64,
    /// Learning rate
    pub learning_rate: f64,
}

impl ProofHeuristic {
    /// Create a new proof heuristic with random initialization
    pub fn new(num_features: usize, description: String) -> Self {
        let mut rng = rand::rng();
        Self {
            id: format!("heur-{}", uuid::Uuid::new_v4()),
            description,
            feature_weights: (0..num_features)
                .map(|_| rng.random::<f64>() - 0.5)
                .collect(),
            bias: 0.0,
            learning_rate: 0.01,
        }
    }

    /// A heuristic whose initial weights (uniform in [-0.5, 0.5)) come from
    /// `rng`, so that seeded agents are reproducible.
    pub(crate) fn with_rng(num_features: usize, description: String, rng: &mut SimRng) -> Self {
        Self {
            id: format!("heur-{:016x}", rng.next_u64()),
            description,
            feature_weights: (0..num_features).map(|_| rng.gen_f64() - 0.5).collect(),
            bias: 0.0,
            learning_rate: 0.01,
        }
    }

    /// Predict score for a given feature vector
    pub fn predict(&self, features: &[f64]) -> f64 {
        let sum: f64 = features
            .iter()
            .zip(&self.feature_weights)
            .map(|(f, w)| f * w)
            .sum();
        (sum + self.bias).tanh() // Sigmoid-like activation
    }

    /// Update weights based on gradient descent
    pub fn train(&mut self, features: &[f64], target: f64, predicted: f64) {
        let error = target - predicted;
        let gradient = error * (1.0 - predicted * predicted); // tanh derivative

        for (weight, feature) in self.feature_weights.iter_mut().zip(features) {
            *weight += self.learning_rate * gradient * feature;
        }
        self.bias += self.learning_rate * gradient;
    }
}

/// Abstraction level for refinement
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbstractionLevel {
    /// Level identifier
    pub id: String,
    /// Level number (0 = most abstract)
    pub level: usize,
    /// Abstracted predicates
    pub predicates: Vec<String>,
    /// Precision at this level
    pub precision: f64,
    /// Whether this level is complete
    pub is_complete: bool,
}

impl AbstractionLevel {
    /// Create a new abstraction level
    pub fn new(level: usize, predicates: Vec<String>) -> Self {
        Self {
            id: format!("abs-{}", uuid::Uuid::new_v4()),
            level,
            predicates,
            precision: 1.0 / (level + 1) as f64,
            is_complete: false,
        }
    }

    /// Refine this abstraction by adding predicates
    pub fn refine(&mut self, new_predicates: Vec<String>) {
        self.predicates.extend(new_predicates);
        self.precision = (self.predicates.len() as f64 / (self.level + 1) as f64).min(1.0);
    }
}

/// Counterexample-Guided Abstraction Refinement (CEGAR) state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CEGARState {
    /// Current abstraction level
    pub current_abstraction: AbstractionLevel,
    /// Counterexamples found
    pub counterexamples: Vec<String>,
    /// Refinement iterations
    pub iterations: usize,
    /// Maximum iterations allowed
    pub max_iterations: usize,
}

impl CEGARState {
    /// Create a new CEGAR state
    pub fn new(initial_predicates: Vec<String>, max_iterations: usize) -> Self {
        Self {
            current_abstraction: AbstractionLevel::new(0, initial_predicates),
            counterexamples: Vec::new(),
            iterations: 0,
            max_iterations,
        }
    }

    /// Records a counterexample given as text and counts an iteration;
    /// returns whether the iteration budget allows another one.
    ///
    /// A counterexample given as text carries no atoms, so nothing is
    /// derived from it: the abstraction is not refined. Refinement from real
    /// counterexamples is [`cegar::run_cegar`] (and [`cegar::CegarRun::to_state`]).
    #[deprecated(
        since = "0.1.7",
        note = "a text counterexample cannot refine anything; use autonomous_agents::cegar::run_cegar"
    )]
    pub fn add_counterexample(&mut self, counterexample: String) -> bool {
        self.counterexamples.push(counterexample);
        self.iterations += 1;
        self.iterations < self.max_iterations
    }

    /// Check if refinement is complete
    pub fn is_complete(&self) -> bool {
        self.current_abstraction.is_complete || self.iterations >= self.max_iterations
    }
}

/// Verification goal
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationGoal {
    /// Goal identifier
    pub id: String,
    /// Goal description
    pub description: String,
    /// Parent goal (if this is a subgoal)
    pub parent_id: Option<String>,
    /// Subgoals
    pub subgoals: Vec<VerificationGoal>,
    /// Goal status
    pub status: GoalStatus,
    /// Complexity estimate
    pub complexity: f64,
}

/// Status of a verification goal
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoalStatus {
    /// Not yet started
    Pending,
    /// Currently being verified
    InProgress,
    /// Successfully verified
    Proven,
    /// Failed to verify
    Failed,
    /// Decomposed into subgoals
    Decomposed,
}

impl VerificationGoal {
    /// Create a new verification goal
    pub fn new(description: String, complexity: f64) -> Self {
        Self {
            id: format!("goal-{}", uuid::Uuid::new_v4()),
            description,
            parent_id: None,
            subgoals: Vec::new(),
            status: GoalStatus::Pending,
            complexity,
        }
    }

    /// Decompose goal into subgoals.
    ///
    /// A goal given only by a description and a complexity has nothing to
    /// decompose: this returns no subgoals and leaves the goal unchanged.
    /// Goals of a statute are built and discharged by
    /// [`VerificationGoal::for_statute`].
    #[deprecated(
        since = "0.1.7",
        note = "a description cannot be decomposed; use VerificationGoal::for_statute"
    )]
    pub fn decompose(&mut self, _max_subgoals: usize) -> Vec<VerificationGoal> {
        Vec::new()
    }

    /// Check if all subgoals are proven
    pub fn all_subgoals_proven(&self) -> bool {
        !self.subgoals.is_empty() && self.subgoals.iter().all(|g| g.status == GoalStatus::Proven)
    }

    /// Calculate total complexity including subgoals
    pub fn total_complexity(&self) -> f64 {
        let mut total = 0.0;
        let mut stack = vec![self];
        while let Some(goal) = stack.pop() {
            total += goal.complexity;
            stack.extend(goal.subgoals.iter());
        }
        total
    }
}

/// Meta-verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaVerificationResult {
    /// Whether the verifier is sound
    pub is_sound: bool,
    /// Whether the verifier is complete
    pub is_complete: bool,
    /// Confidence level (0-1)
    pub confidence: f64,
    /// Properties checked
    pub properties_checked: Vec<String>,
    /// Inconsistencies found
    pub inconsistencies: Vec<String>,
}

impl MetaVerificationResult {
    /// Create a new meta-verification result
    pub fn new() -> Self {
        Self {
            is_sound: true,
            is_complete: true,
            confidence: 1.0,
            properties_checked: Vec::new(),
            inconsistencies: Vec::new(),
        }
    }

    /// Add a checked property
    pub fn add_property(&mut self, property: String, holds: bool) {
        self.properties_checked.push(property.clone());
        if !holds {
            self.inconsistencies.push(property);
            self.confidence *= 0.9; // Decrease confidence
        }
    }

    /// Calculate overall health score
    pub fn health_score(&self) -> f64 {
        let soundness_score = if self.is_sound { 1.0 } else { 0.0 };
        let completeness_score = if self.is_complete { 1.0 } else { 0.0 };
        let consistency_score =
            1.0 - (self.inconsistencies.len() as f64 / self.properties_checked.len().max(1) as f64);

        (soundness_score + completeness_score + consistency_score + self.confidence) / 4.0
    }
}

impl Default for MetaVerificationResult {
    fn default() -> Self {
        Self::new()
    }
}

/// Agent configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Enable strategy learning
    pub enable_strategy_learning: bool,
    /// Enable proof heuristics
    pub enable_proof_heuristics: bool,
    /// Enable CEGAR
    pub enable_cegar: bool,
    /// Enable goal decomposition
    pub enable_goal_decomposition: bool,
    /// Enable meta-verification
    pub enable_meta_verification: bool,
    /// Maximum CEGAR iterations
    pub max_cegar_iterations: usize,
    /// Maximum goal decomposition depth
    pub max_decomposition_depth: usize,
    /// Learning rate for heuristics
    pub learning_rate: f64,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            enable_strategy_learning: true,
            enable_proof_heuristics: true,
            enable_cegar: true,
            enable_goal_decomposition: true,
            enable_meta_verification: true,
            max_cegar_iterations: 10,
            max_decomposition_depth: 3,
            learning_rate: 0.01,
        }
    }
}

/// Autonomous verification agent (see the [module documentation](self)).
#[derive(Clone)]
pub struct AutonomousAgent {
    /// Agent configuration
    config: AgentConfig,
    /// Available strategies
    strategies: Vec<VerificationStrategy>,
    /// Proof heuristics
    heuristics: Vec<ProofHeuristic>,
    /// Verification history
    history: VerificationHistory,
    /// The verifier whose checks the agent runs.
    verifier: Arc<crate::StatuteVerifier>,
    /// The decider meta-verification tests.
    decider: learning::ApplicabilityDecider,
    /// The source of timestamps and durations.
    clock: Arc<dyn Clock>,
    /// The source of random orders and samples.
    rng: SimRng,
    /// UCB1 statistics, one per strategy.
    arms: Vec<learning::ArmStats>,
    /// Runs and failures per statute content digest.
    experience: HashMap<String, (u64, u64)>,
}

impl std::fmt::Debug for AutonomousAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutonomousAgent")
            .field("config", &self.config)
            .field("strategies", &self.strategies)
            .field("heuristics", &self.heuristics)
            .field("history", &self.history)
            .field("clock", &self.clock)
            .field("rng", &self.rng)
            .field("arms", &self.arms)
            .field("experience", &self.experience.len())
            .finish_non_exhaustive()
    }
}

/// Verification history for learning
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VerificationHistory {
    /// Total verifications performed
    pub total_verifications: usize,
    /// Successful verifications
    pub successful_verifications: usize,
    /// Failed verifications
    pub failed_verifications: usize,
    /// Average time per verification (ms)
    pub avg_time_ms: u64,
    /// Strategy performance log
    pub strategy_log: Vec<StrategyPerformance>,
}

/// Performance record for a strategy
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyPerformance {
    /// Strategy ID
    pub strategy_id: String,
    /// When the result was recorded, in milliseconds since the Unix epoch
    pub timestamp: u64,
    /// Success flag
    pub success: bool,
    /// Time taken (ms)
    pub time_ms: u64,
}

impl VerificationHistory {
    /// Record a verification result, stamped with the system clock
    /// (Unix milliseconds): [`VerificationHistory::record_at`] with
    /// [`SystemClock`].
    pub fn record(&mut self, strategy_id: String, success: bool, time_ms: u64) {
        self.record_at(strategy_id, success, time_ms, &SystemClock);
    }

    /// Record a verification result, stamped with `clock`'s time in Unix
    /// milliseconds (0 for an instant before 1970).
    pub fn record_at(
        &mut self,
        strategy_id: String,
        success: bool,
        time_ms: u64,
        clock: &dyn Clock,
    ) {
        self.total_verifications += 1;
        if success {
            self.successful_verifications += 1;
        } else {
            self.failed_verifications += 1;
        }

        // Update average time
        self.avg_time_ms = ((self.avg_time_ms as f64 * (self.total_verifications - 1) as f64
            + time_ms as f64)
            / self.total_verifications as f64) as u64;

        self.strategy_log.push(StrategyPerformance {
            strategy_id,
            timestamp: u64::try_from(clock.unix_millis()).unwrap_or(0),
            success,
            time_ms,
        });
    }

    /// Get success rate
    pub fn success_rate(&self) -> f64 {
        if self.total_verifications == 0 {
            0.0
        } else {
            self.successful_verifications as f64 / self.total_verifications as f64
        }
    }
}

impl AutonomousAgent {
    /// Create a new autonomous agent with the default verifier, the system
    /// clock and a generator seeded from the operating system.
    pub fn new(config: AgentConfig) -> Self {
        Self::with_seed(config, rand::rng().random::<u64>())
    }

    /// Create an agent whose random choices (initial heuristic weights,
    /// random orders, samples) are all determined by `seed`.
    pub fn with_seed(config: AgentConfig, seed: u64) -> Self {
        let mut rng = SimRng::seed_from_u64(seed);
        let strategies = vec![
            VerificationStrategy::new("Depth-First Search".to_string(), StrategyType::DepthFirst),
            VerificationStrategy::new(
                "Breadth-First Search".to_string(),
                StrategyType::BreadthFirst,
            ),
            VerificationStrategy::new(
                "Heuristic-Guided".to_string(),
                StrategyType::HeuristicGuided,
            ),
            VerificationStrategy::new(
                "Reinforcement Learning".to_string(),
                StrategyType::ReinforcementLearning,
            ),
        ];
        let heuristics = vec![
            ProofHeuristic::with_rng(10, "Complexity-based heuristic".to_string(), &mut rng),
            ProofHeuristic::with_rng(10, "Size-based heuristic".to_string(), &mut rng),
        ];
        let arms = vec![learning::ArmStats::default(); strategies.len()];
        Self {
            config,
            strategies,
            heuristics,
            history: VerificationHistory::default(),
            verifier: Arc::new(crate::StatuteVerifier::new()),
            decider: Arc::new(crate::checks::logic::can_apply),
            clock: Arc::new(SystemClock),
            rng,
            arms,
            experience: HashMap::new(),
        }
    }

    /// Runs the checks of `verifier` (its principles and predicates)
    /// instead of the default verifier's.
    #[must_use]
    pub fn with_verifier(mut self, verifier: crate::StatuteVerifier) -> Self {
        self.verifier = Arc::new(verifier);
        self
    }

    /// Stamps and times runs with `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Meta-verifies `decider` instead of
    /// [`crate::checks::logic::can_apply`] (to test another decision
    /// procedure against brute force and CEGAR).
    #[must_use]
    pub fn with_decider(mut self, decider: learning::ApplicabilityDecider) -> Self {
        self.decider = decider;
        self
    }

    /// The strategy the next run will use: UCB1 over the rewards so far
    /// (see [`learning`]); the first strategy when learning is disabled.
    pub fn select_strategy(&self) -> &VerificationStrategy {
        let i = self
            .ucb_choice()
            .min(self.strategies.len().saturating_sub(1));
        &self.strategies[i]
    }

    /// Extract features from a statute for heuristic prediction
    fn extract_features(statute: &Statute) -> Vec<f64> {
        vec![
            statute.preconditions.len() as f64,
            statute.title.len() as f64 / 100.0,
            if statute.discretion_logic.is_some() {
                1.0
            } else {
                0.0
            },
            statute.version as f64,
            statute.derives_from.len() as f64,
            statute.applies_to.len() as f64,
            statute.exceptions.len() as f64,
            (statute.preconditions.len() as f64).ln().max(0.0),
            if statute.jurisdiction.is_some() {
                1.0
            } else {
                0.0
            },
            1.0, // Bias feature
        ]
    }

    /// Verify statutes with learning: [`AutonomousAgent::run`] without the
    /// full record. `success` is the verifier's outcome (every check ran
    /// and passed).
    pub fn verify_with_learning(&mut self, statutes: &[Statute]) -> AutonomousVerificationResult {
        self.run(statutes).result
    }

    /// Generate a learning report
    pub fn generate_learning_report(&self) -> String {
        let mut report = String::new();
        report.push_str("# Autonomous Agent Learning Report\n\n");

        report.push_str(&format!(
            "**Total Verifications**: {}\n",
            self.history.total_verifications
        ));
        report.push_str(&format!(
            "**Success Rate**: {:.2}%\n",
            self.history.success_rate() * 100.0
        ));
        report.push_str(&format!(
            "**Average Time**: {}ms\n\n",
            self.history.avg_time_ms
        ));

        report.push_str("## Strategy Performance\n\n");
        for strategy in &self.strategies {
            report.push_str(&format!(
                "- **{}**: Priority={:.3}, Success Rate={:.2}%, Avg Time={}ms, Used {} times\n",
                strategy.name,
                strategy.priority,
                strategy.success_rate * 100.0,
                strategy.avg_time_ms,
                strategy.usage_count
            ));
        }

        report.push_str("\n## Heuristics\n\n");
        for heuristic in &self.heuristics {
            report.push_str(&format!(
                "- **{}**: {} features, bias={:.3}\n",
                heuristic.description,
                heuristic.feature_weights.len(),
                heuristic.bias
            ));
        }

        report
    }

    /// The strategy with the largest mean reward so far (the first one
    /// before any run).
    pub fn best_strategy(&self) -> &VerificationStrategy {
        let i = self
            .best_choice()
            .min(self.strategies.len().saturating_sub(1));
        &self.strategies[i]
    }

    /// Get verification history
    pub fn history(&self) -> &VerificationHistory {
        &self.history
    }
}

/// Result of autonomous verification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomousVerificationResult {
    /// Whether verification succeeded
    pub success: bool,
    /// Strategy used
    pub strategy_used: String,
    /// Number of refinement iterations
    pub iterations: usize,
    /// Number of goals proven
    pub goals_proven: usize,
    /// Number of goals failed
    pub goals_failed: usize,
    /// CEGAR states
    pub cegar_states: Vec<CEGARState>,
    /// Verification goals
    pub goals: Vec<VerificationGoal>,
    /// Heuristic predictions
    pub heuristic_predictions: Vec<Vec<f64>>,
    /// Meta-verification result
    pub meta_verification: MetaVerificationResult,
    /// Time taken (ms)
    pub time_ms: u64,
}

#[cfg(test)]
mod tests;
