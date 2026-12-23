//! Probabilistic Legal Reasoning
//!
//! This module provides tools for handling uncertainty in legal reasoning through:
//! - Bayesian networks for modeling conditional dependencies
//! - Probabilistic condition evaluation with confidence scores
//! - Monte Carlo simulation for outcome prediction
//! - Probabilistic entailment with confidence intervals
//! - Risk quantification for legal decisions
//!
//! # Inference
//!
//! [`BayesianNetwork::try_query`] computes `P(node | evidence)` **exactly**
//! by variable elimination over the ancestors of the query; networks too
//! large for that are handled by [`BayesianNetwork::likelihood_weighting`].
//! [`MonteCarloSimulator`] draws samples from the network (ancestral
//! sampling in topological order, likelihood weighting for evidence) with a
//! seedable generator. Conditional probability tables are given in full
//! ([`BayesianNetwork::set_cpt`]) or as a noisy-OR gate
//! ([`BayesianNetwork::add_noisy_or`]); nothing is guessed for a row that
//! was not given: a query that needs it fails with
//! [`NetworkError::MissingCptRow`].
//!
//! # Examples
//!
//! ```
//! use legalis_core::probabilistic::{BayesianNetwork, ProbabilisticEvaluator};
//!
//! // Create a Bayesian network for legal reasoning
//! let mut network = BayesianNetwork::new();
//! network.add_node("age_over_18", 0.85);
//! network.add_node("has_license", 0.60);
//! network.set_cpt(
//!     "can_drive",
//!     &["age_over_18", "has_license"],
//!     &[
//!         (vec![true, true], 0.95),
//!         (vec![true, false], 0.02),
//!         (vec![false, true], 0.01),
//!         (vec![false, false], 0.0),
//!     ],
//! )?;
//!
//! // Query the network
//! let prob = network.try_query("can_drive", &[("age_over_18", true), ("has_license", true)])?;
//! assert!(prob > 0.8);
//! # Ok::<(), legalis_core::probabilistic::NetworkError>(())
//! ```

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

mod construction;
#[cfg(feature = "serde")]
mod cpt_serde;
mod error;
mod inference;
mod sampling;

pub use error::NetworkError;
pub use inference::{MAX_FACTOR_VARIABLES, MAX_PARENTS};
pub use sampling::WeightedEstimate;

use crate::sim_rng::SimRng;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// A node in a Bayesian network representing a legal proposition
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct BayesianNode {
    /// Unique identifier for the node
    pub id: String,
    /// Prior probability (unconditional probability)
    pub prior: f64,
    /// Parent nodes this node depends on
    pub parents: Vec<String>,
    /// Conditional probability table
    /// Maps parent states to probability of this node being true
    ///
    /// In human-readable formats (JSON) a non-empty table is written as a
    /// list of `[states, probability]` pairs, because a JSON object key
    /// must be a string (0.1.6 could not write a non-empty table to JSON),
    /// and an empty table as `{}`, as 0.1.6 wrote it. Both forms are read,
    /// as is a map with sequence keys where the format carries them
    /// (YAML); compact formats keep the map encoding.
    #[cfg_attr(feature = "serde", serde(with = "cpt_serde"))]
    pub cpt: HashMap<Vec<bool>, f64>,
}

impl BayesianNode {
    /// Create a new Bayesian node with a prior probability
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::probabilistic::BayesianNode;
    ///
    /// let node = BayesianNode::new("age_over_18", 0.75);
    /// assert_eq!(node.id, "age_over_18");
    /// assert_eq!(node.prior, 0.75);
    /// ```
    pub fn new(id: impl Into<String>, prior: f64) -> Self {
        assert!(
            (0.0..=1.0).contains(&prior),
            "Prior probability must be between 0 and 1"
        );
        Self {
            id: id.into(),
            prior,
            parents: Vec::new(),
            cpt: HashMap::new(),
        }
    }

    /// Add a parent node dependency
    pub fn add_parent(&mut self, parent_id: String) {
        if !self.parents.contains(&parent_id) {
            self.parents.push(parent_id);
        }
    }

    /// Set conditional probability for a specific parent configuration
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::probabilistic::BayesianNode;
    ///
    /// let mut node = BayesianNode::new("can_drive", 0.5);
    /// node.add_parent("age_over_18".to_string());
    /// node.add_parent("has_license".to_string());
    /// node.set_conditional_probability(vec![true, true], 0.95);
    /// node.set_conditional_probability(vec![true, false], 0.05);
    /// ```
    pub fn set_conditional_probability(&mut self, parent_states: Vec<bool>, probability: f64) {
        assert!(
            (0.0..=1.0).contains(&probability),
            "Probability must be between 0 and 1"
        );
        assert_eq!(
            parent_states.len(),
            self.parents.len(),
            "Parent states must match number of parents"
        );
        self.cpt.insert(parent_states, probability);
    }

    /// Get the probability of this node being true given parent states.
    ///
    /// A node without parents gives its prior. For a node with parents
    /// every parent needs a state and the table needs the row; otherwise
    /// the probability is undefined and `NaN` is returned (0.1.6 treated a
    /// parent without a state as false and fell back to the prior for a
    /// missing row). [`BayesianNode::try_probability`] says what is missing.
    pub fn probability(&self, parent_states: &[(String, bool)]) -> f64 {
        self.try_probability(parent_states).unwrap_or(f64::NAN)
    }
}

impl PartialEq for BayesianNode {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for BayesianNode {}

impl Hash for BayesianNode {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// Bayesian Network for modeling uncertainty in legal reasoning
///
/// A Bayesian network represents probabilistic relationships between
/// legal conditions and outcomes. Nodes represent propositions
/// (e.g., "applicant is over 18") and edges represent dependencies.
///
/// # Examples
///
/// ```
/// use legalis_core::probabilistic::BayesianNetwork;
///
/// let mut network = BayesianNetwork::new();
///
/// // Add independent nodes
/// network.add_node("is_citizen", 0.90);
/// network.add_node("age_over_18", 0.75);
///
/// // A dependent node: a noisy-OR of its two causes with a leak.
/// network.add_noisy_or(
///     "can_vote",
///     &[("is_citizen", 0.9), ("age_over_18", 0.9)],
///     0.01,
/// )?;
///
/// // Query probability
/// let evidence = vec![("is_citizen", true), ("age_over_18", true)];
/// let prob = network.try_query("can_vote", &evidence)?;
/// assert!((prob - (1.0 - 0.99 * 0.1 * 0.1)).abs() < 1e-12);
/// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct BayesianNetwork {
    /// Nodes in the network
    nodes: HashMap<String, BayesianNode>,
    /// Root nodes that were created implicitly and have no prior yet
    #[cfg_attr(feature = "serde", serde(default))]
    unspecified_priors: HashSet<String>,
}

impl BayesianNetwork {
    /// Create a new empty Bayesian network
    pub fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            unspecified_priors: HashSet::new(),
        }
    }

    /// Add a node with a prior probability
    ///
    /// # Panics
    ///
    /// When `prior` is not in `[0, 1]`; [`BayesianNetwork::try_add_node`]
    /// returns an error instead.
    ///
    /// # Examples
    /// ```
    /// use legalis_core::probabilistic::BayesianNetwork;
    /// let mut network = BayesianNetwork::new();
    /// network.add_node("has_standing", 0.80);
    /// ```
    pub fn add_node(&mut self, id: impl Into<String>, prior: f64) {
        let id_str = id.into();
        self.unspecified_priors.remove(&id_str);
        self.nodes
            .insert(id_str.clone(), BayesianNode::new(id_str, prior));
    }

    /// Records the one probability the caller gave: `P(node = true | all
    /// parents true)`.
    ///
    /// Every other row of the table stays **unspecified** (0.1.6 invented
    /// them as 0.1, 0.3 and 0.05 times this number, and used the prior for
    /// three or more parents). A query that observes all the parents as
    /// true can be answered; a query that needs another row fails with
    /// [`NetworkError::MissingCptRow`]. A parent that is not in the network
    /// is created without a prior ([`NetworkError::MissingPrior`] until
    /// [`BayesianNetwork::add_node`] or [`BayesianNetwork::set_prior`]
    /// gives it one). With no parents the probability is the node's prior.
    ///
    /// Use [`BayesianNetwork::set_cpt`] (every row) or
    /// [`BayesianNetwork::add_noisy_or`] (a gate with explicit strengths).
    ///
    /// # Panics
    ///
    /// When `probability` is not in `[0, 1]`.
    #[deprecated(
        since = "0.1.7",
        note = "specify the whole table with set_cpt or a noisy-OR gate with add_noisy_or"
    )]
    pub fn add_conditional_probability(
        &mut self,
        node_id: impl Into<String>,
        parent_ids: &[&str],
        probability: f64,
    ) {
        let node_id_str = node_id.into();

        for parent_id in parent_ids {
            if !self.nodes.contains_key(*parent_id) {
                self.unspecified_priors.insert((*parent_id).to_string());
                self.nodes.insert(
                    (*parent_id).to_string(),
                    BayesianNode {
                        id: (*parent_id).to_string(),
                        prior: 0.0,
                        parents: Vec::new(),
                        cpt: HashMap::new(),
                    },
                );
            }
        }

        if parent_ids.is_empty() {
            self.unspecified_priors.remove(&node_id_str);
            self.nodes.insert(
                node_id_str.clone(),
                BayesianNode::new(node_id_str, probability),
            );
            return;
        }

        let node = self
            .nodes
            .entry(node_id_str.clone())
            .or_insert_with(|| BayesianNode {
                id: node_id_str.clone(),
                prior: 0.0,
                parents: Vec::new(),
                cpt: HashMap::new(),
            });
        let wanted: Vec<String> = parent_ids.iter().map(|p| (*p).to_string()).collect();
        if node.parents != wanted {
            node.parents = wanted;
            node.cpt.clear();
        }
        node.set_conditional_probability(vec![true; parent_ids.len()], probability);
        self.unspecified_priors.remove(&node_id_str);
    }

    /// The exact probability of a node given evidence, or `NaN` when it is
    /// undefined.
    ///
    /// The same as [`BayesianNetwork::try_query`] (exact inference over the
    /// whole network with marginalisation of the unobserved nodes; 0.1.6
    /// read a single table row and ignored everything it did not observe),
    /// except that every error gives `NaN`, including an unknown node
    /// (0.1.6 gave 0.0). `try_query` says what is wrong.
    ///
    /// # Examples
    /// ```
    /// use legalis_core::probabilistic::BayesianNetwork;
    /// let mut network = BayesianNetwork::new();
    /// network.add_node("employed", 0.70);
    /// network.set_cpt(
    ///     "income_sufficient",
    ///     &["employed"],
    ///     &[(vec![true], 0.85), (vec![false], 0.10)],
    /// )?;
    /// // Marginalising over "employed": 0.7 * 0.85 + 0.3 * 0.10.
    /// let prob = network.query("income_sufficient", &[] as &[(&str, bool)]);
    /// assert!((prob - 0.625).abs() < 1e-12);
    /// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
    /// ```
    pub fn query(&self, node_id: &str, evidence: &[(impl AsRef<str>, bool)]) -> f64 {
        self.try_query(node_id, evidence).unwrap_or(f64::NAN)
    }

    /// Get all nodes in the network
    pub fn nodes(&self) -> &HashMap<String, BayesianNode> {
        &self.nodes
    }

    /// Get number of nodes in the network
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Check if network contains a node
    pub fn contains_node(&self, id: &str) -> bool {
        self.nodes.contains_key(id)
    }

    /// Remove a node from the network
    pub fn remove_node(&mut self, id: &str) -> Option<BayesianNode> {
        self.nodes.remove(id)
    }
}

impl Default for BayesianNetwork {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of probabilistic evaluation with confidence score
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ProbabilisticResult {
    /// The outcome (true/false)
    pub outcome: bool,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Explanation of how the confidence was computed
    pub explanation: String,
}

impl ProbabilisticResult {
    /// Create a new probabilistic result
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::probabilistic::ProbabilisticResult;
    ///
    /// let result = ProbabilisticResult::new(true, 0.85, "High confidence based on evidence");
    /// assert!(result.outcome);
    /// assert!(result.confidence > 0.8);
    /// ```
    pub fn new(outcome: bool, confidence: f64, explanation: impl Into<String>) -> Self {
        assert!(
            (0.0..=1.0).contains(&confidence),
            "Confidence must be between 0 and 1"
        );
        Self {
            outcome,
            confidence,
            explanation: explanation.into(),
        }
    }

    /// Check if the result is highly confident (>= 0.8)
    pub fn is_highly_confident(&self) -> bool {
        self.confidence >= 0.8
    }

    /// Check if the result is uncertain (< 0.6)
    pub fn is_uncertain(&self) -> bool {
        self.confidence < 0.6
    }

    /// Get confidence level as a category
    pub fn confidence_level(&self) -> &str {
        match self.confidence {
            c if c >= 0.9 => "Very High",
            c if c >= 0.8 => "High",
            c if c >= 0.6 => "Moderate",
            c if c >= 0.4 => "Low",
            _ => "Very Low",
        }
    }
}

/// Evaluator for probabilistic condition evaluation
///
/// # Examples
///
/// ```
/// use legalis_core::probabilistic::{ProbabilisticEvaluator, BayesianNetwork};
///
/// let mut network = BayesianNetwork::new();
/// network.add_node("age_verified", 0.90);
/// network.add_node("income_verified", 0.85);
/// network.add_noisy_or(
///     "eligible",
///     &[("age_verified", 0.9), ("income_verified", 0.8)],
///     0.0,
/// )?;
///
/// let evaluator = ProbabilisticEvaluator::new(network);
/// let result = evaluator.try_evaluate("eligible", &[
///     ("age_verified", true),
///     ("income_verified", true)
/// ])?;
///
/// assert!(result.outcome);
/// assert!((result.confidence - 0.98).abs() < 1e-12);
/// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ProbabilisticEvaluator {
    /// The underlying Bayesian network
    network: BayesianNetwork,
    /// Threshold for considering a result as "true"
    threshold: f64,
}

impl ProbabilisticEvaluator {
    /// Create a new probabilistic evaluator with default threshold (0.5)
    pub fn new(network: BayesianNetwork) -> Self {
        Self {
            network,
            threshold: 0.5,
        }
    }

    /// Create a new evaluator with a custom threshold
    pub fn with_threshold(network: BayesianNetwork, threshold: f64) -> Self {
        assert!(
            (0.0..=1.0).contains(&threshold),
            "Threshold must be between 0 and 1"
        );
        Self { network, threshold }
    }

    /// Evaluate a proposition given evidence.
    ///
    /// The same as [`ProbabilisticEvaluator::try_evaluate`], except that
    /// when the probability cannot be computed the result is "undetermined":
    /// outcome `false`, confidence 0 and an explanation that names the
    /// error.
    pub fn evaluate(
        &self,
        proposition: &str,
        evidence: &[(impl AsRef<str>, bool)],
    ) -> ProbabilisticResult {
        match self.try_evaluate(proposition, evidence) {
            Ok(result) => result,
            Err(error) => ProbabilisticResult::new(false, 0.0, format!("Undetermined: {error}")),
        }
    }

    /// Evaluate a proposition given evidence: the exact posterior
    /// probability ([`BayesianNetwork::try_query`]) against the threshold.
    ///
    /// # Errors
    ///
    /// The errors of [`BayesianNetwork::try_query`].
    pub fn try_evaluate(
        &self,
        proposition: &str,
        evidence: &[(impl AsRef<str>, bool)],
    ) -> Result<ProbabilisticResult, NetworkError> {
        let probability = self.network.try_query(proposition, evidence)?;
        let outcome = probability >= self.threshold;
        let explanation = format!(
            "Probability: {:.2}%, Threshold: {:.2}%",
            probability * 100.0,
            self.threshold * 100.0
        );

        Ok(ProbabilisticResult::new(outcome, probability, explanation))
    }

    /// Get the underlying network
    pub fn network(&self) -> &BayesianNetwork {
        &self.network
    }

    /// Get the threshold
    pub fn threshold(&self) -> f64 {
        self.threshold
    }

    /// Set a new threshold
    pub fn set_threshold(&mut self, threshold: f64) {
        assert!(
            (0.0..=1.0).contains(&threshold),
            "Threshold must be between 0 and 1"
        );
        self.threshold = threshold;
    }
}

/// Monte Carlo simulation result with statistical distribution
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct SimulationResult {
    /// Number of simulations run
    pub iterations: usize,
    /// Mean outcome (proportion of successful outcomes)
    pub mean: f64,
    /// Standard deviation
    pub std_dev: f64,
    /// Minimum observed value
    pub min: f64,
    /// Maximum observed value
    pub max: f64,
    /// Confidence interval (lower bound, upper bound) at 95%
    pub confidence_interval: (f64, f64),
    /// Outcome distribution (histogram)
    pub distribution: Vec<(String, usize)>,
}

impl SimulationResult {
    /// Create a new simulation result
    pub fn new(
        iterations: usize,
        mean: f64,
        std_dev: f64,
        min: f64,
        max: f64,
        confidence_interval: (f64, f64),
        distribution: Vec<(String, usize)>,
    ) -> Self {
        Self {
            iterations,
            mean,
            std_dev,
            min,
            max,
            confidence_interval,
            distribution,
        }
    }

    /// Check if the result is statistically significant
    pub fn is_significant(&self) -> bool {
        self.std_dev < 0.1
    }

    /// Get the confidence interval width
    pub fn confidence_width(&self) -> f64 {
        self.confidence_interval.1 - self.confidence_interval.0
    }

    /// Get the coefficient of variation (relative std deviation)
    pub fn coefficient_of_variation(&self) -> f64 {
        if self.mean == 0.0 {
            0.0
        } else {
            self.std_dev / self.mean
        }
    }
}

/// Monte Carlo simulator for legal outcome prediction
///
/// Draws samples from the network (ancestral sampling in topological
/// order; likelihood weighting for evidence, see the `sampling` module)
/// and estimates the probability of a target. With a seed the run is
/// reproducible; without one the generator is seeded from system entropy.
///
/// # Examples
///
/// ```
/// use legalis_core::probabilistic::{MonteCarloSimulator, BayesianNetwork};
///
/// let mut network = BayesianNetwork::new();
/// network.add_node("age_verified", 0.85);
/// network.add_node("income_verified", 0.80);
/// network.add_noisy_or(
///     "eligible",
///     &[("age_verified", 0.9), ("income_verified", 0.9)],
///     0.0,
/// )?;
///
/// let simulator = MonteCarloSimulator::with_seed(network, 7);
/// let result = simulator.try_simulate("eligible", 1000)?;
///
/// println!("Mean probability: {:.2}%", result.mean * 100.0);
/// println!("Confidence interval: ({:.2}, {:.2})", result.confidence_interval.0, result.confidence_interval.1);
/// assert!(result.iterations == 1000);
/// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct MonteCarloSimulator {
    /// The underlying Bayesian network
    network: BayesianNetwork,
    /// Random seed for reproducibility
    seed: Option<u64>,
}

impl MonteCarloSimulator {
    /// Create a new Monte Carlo simulator
    pub fn new(network: BayesianNetwork) -> Self {
        Self {
            network,
            seed: None,
        }
    }

    /// Create a simulator with a specific random seed
    pub fn with_seed(network: BayesianNetwork, seed: u64) -> Self {
        Self {
            network,
            seed: Some(seed),
        }
    }

    /// Run Monte Carlo simulation for a target proposition.
    ///
    /// The same as [`MonteCarloSimulator::try_simulate`], except that when
    /// the simulation cannot run (unknown target, cycle, missing table row,
    /// zero iterations) every statistic of the result is `NaN` and
    /// `iterations` is 0.
    ///
    /// # Arguments
    ///
    /// * `target` - The proposition to simulate
    /// * `iterations` - Number of simulation runs
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::probabilistic::{MonteCarloSimulator, BayesianNetwork};
    ///
    /// let mut network = BayesianNetwork::new();
    /// network.add_node("condition_met", 0.75);
    ///
    /// let simulator = MonteCarloSimulator::with_seed(network, 1);
    /// let result = simulator.simulate("condition_met", 5000);
    ///
    /// assert!(result.mean > 0.7 && result.mean < 0.8);
    /// ```
    pub fn simulate(&self, target: &str, iterations: usize) -> SimulationResult {
        self.simulate_with_evidence(target, &[], iterations)
    }

    /// Estimates the probability of `target` by sampling the network
    /// `iterations` times.
    ///
    /// Every node is drawn in topological order from its probability given
    /// the drawn parents, so a sample has the probability the network gives
    /// it. `mean` is the fraction of samples in which the target is true;
    /// `std_dev` the standard deviation of that 0/1 outcome;
    /// `confidence_interval` the Wilson score interval at 95 %; `min` and
    /// `max` the smallest and largest outcome observed; `distribution` a
    /// ten-bucket histogram of the outcomes (all mass is in the first and
    /// the last bucket).
    ///
    /// # Errors
    ///
    /// [`NetworkError`] for an unknown node, a cycle, a root without a
    /// prior, a missing table row, zero iterations, or a failing entropy
    /// source when no seed was set.
    pub fn try_simulate(
        &self,
        target: &str,
        iterations: usize,
    ) -> Result<SimulationResult, NetworkError> {
        self.try_simulate_with_evidence(target, &[], iterations)
    }

    /// Simulate with specific evidence fixed.
    ///
    /// The same as [`MonteCarloSimulator::try_simulate_with_evidence`],
    /// except that failures give an all-`NaN` result (see
    /// [`MonteCarloSimulator::simulate`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::probabilistic::{MonteCarloSimulator, BayesianNetwork};
    ///
    /// let mut network = BayesianNetwork::new();
    /// network.add_node("age_verified", 0.85);
    /// network.set_cpt(
    ///     "eligible",
    ///     &["age_verified"],
    ///     &[(vec![true], 0.90), (vec![false], 0.05)],
    /// )?;
    ///
    /// let simulator = MonteCarloSimulator::with_seed(network, 3);
    /// let result = simulator.simulate_with_evidence(
    ///     "eligible",
    ///     &[("age_verified", true)],
    ///     1000
    /// );
    ///
    /// assert!(result.mean > 0.85);
    /// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
    /// ```
    pub fn simulate_with_evidence(
        &self,
        target: &str,
        fixed_evidence: &[(&str, bool)],
        iterations: usize,
    ) -> SimulationResult {
        match self.try_simulate_with_evidence(target, fixed_evidence, iterations) {
            Ok(result) => result,
            Err(_) => SimulationResult::new(
                0,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                (f64::NAN, f64::NAN),
                Vec::new(),
            ),
        }
    }

    /// Like [`MonteCarloSimulator::try_simulate`] with some nodes fixed to
    /// observed values: the others are drawn, and each sample is weighted
    /// by the probability of the observations given the drawn parents
    /// (likelihood weighting). `mean` is the weighted fraction of samples in
    /// which the target is true, the interval uses the effective sample
    /// size, `min`, `max` and `distribution` count only samples of positive
    /// weight.
    ///
    /// # Errors
    ///
    /// [`NetworkError`], as for [`MonteCarloSimulator::try_simulate`], and
    /// for contradictory evidence or evidence no sample was consistent
    /// with ([`NetworkError::ZeroWeight`]).
    pub fn try_simulate_with_evidence(
        &self,
        target: &str,
        fixed_evidence: &[(&str, bool)],
        iterations: usize,
    ) -> Result<SimulationResult, NetworkError> {
        let mut roots: Vec<&str> = vec![target];
        roots.extend(fixed_evidence.iter().map(|(id, _)| *id));
        let plan = self.network.plan(&roots)?;
        let observed = inference::resolve_evidence(&plan, fixed_evidence)?;
        let target_position = plan
            .position(target)
            .ok_or_else(|| NetworkError::UnknownNode(target.to_string()))?;
        let mut rng = match self.seed {
            Some(seed) => SimRng::seed_from_u64(seed),
            None => {
                SimRng::from_system_entropy().map_err(|e| NetworkError::Entropy(e.to_string()))?
            }
        };
        let run = sampling::run_weighted(&plan, target_position, &observed, iterations, &mut rng)?;
        let estimate = run.estimate()?;

        let p = estimate.probability;
        let false_count = run.positive - run.true_count;
        let buckets = 10;
        let mut counts = vec![0usize; buckets];
        counts[0] = false_count;
        counts[buckets - 1] = run.true_count;
        let distribution = counts
            .iter()
            .enumerate()
            .map(|(i, count)| {
                let lower = i as f64 / buckets as f64;
                let upper = (i + 1) as f64 / buckets as f64;
                (format!("{lower:.2}-{upper:.2}"), *count)
            })
            .collect();

        Ok(SimulationResult::new(
            iterations,
            p,
            (p * (1.0 - p)).sqrt(),
            if false_count > 0 { 0.0 } else { 1.0 },
            if run.true_count > 0 { 1.0 } else { 0.0 },
            estimate.interval,
            distribution,
        ))
    }

    /// Get the underlying network
    pub fn network(&self) -> &BayesianNetwork {
        &self.network
    }

    /// Get the random seed if set
    pub fn seed(&self) -> Option<u64> {
        self.seed
    }
}

/// Probabilistic entailment result with confidence intervals
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ProbabilisticEntailment {
    /// The entailed proposition
    pub proposition: String,
    /// Probability of entailment
    pub probability: f64,
    /// Confidence interval (lower, upper)
    pub confidence_interval: (f64, f64),
    /// Supporting evidence
    pub evidence: Vec<(String, bool)>,
    /// Explanation of the entailment
    pub explanation: String,
}

impl ProbabilisticEntailment {
    /// Create a new probabilistic entailment
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::probabilistic::ProbabilisticEntailment;
    ///
    /// let entailment = ProbabilisticEntailment::new(
    ///     "eligible_for_benefit",
    ///     0.85,
    ///     (0.80, 0.90),
    ///     vec![("age_verified".to_string(), true)],
    ///     "High confidence based on verified age"
    /// );
    ///
    /// assert_eq!(entailment.proposition, "eligible_for_benefit");
    /// assert!(entailment.is_highly_probable());
    /// ```
    pub fn new(
        proposition: impl Into<String>,
        probability: f64,
        confidence_interval: (f64, f64),
        evidence: Vec<(String, bool)>,
        explanation: impl Into<String>,
    ) -> Self {
        assert!(
            (0.0..=1.0).contains(&probability),
            "Probability must be between 0 and 1"
        );
        Self {
            proposition: proposition.into(),
            probability,
            confidence_interval,
            evidence,
            explanation: explanation.into(),
        }
    }

    /// Check if the entailment is highly probable (>= 0.8)
    pub fn is_highly_probable(&self) -> bool {
        self.probability >= 0.8
    }

    /// Check if the entailment is uncertain (< 0.6)
    pub fn is_uncertain(&self) -> bool {
        self.probability < 0.6
    }

    /// Get the confidence interval width
    pub fn confidence_width(&self) -> f64 {
        self.confidence_interval.1 - self.confidence_interval.0
    }

    /// Get probability category
    pub fn probability_category(&self) -> &str {
        match self.probability {
            p if p >= 0.9 => "Very High",
            p if p >= 0.75 => "High",
            p if p >= 0.5 => "Moderate",
            p if p >= 0.25 => "Low",
            _ => "Very Low",
        }
    }
}

/// Probabilistic entailment engine
///
/// Computes what legal conclusions follow from statutes and facts
/// with associated probability and confidence intervals.
///
/// # Examples
///
/// ```
/// use legalis_core::probabilistic::{ProbabilisticEntailmentEngine, BayesianNetwork};
///
/// let mut network = BayesianNetwork::new();
/// network.add_node("age_over_65", 0.30);
/// network.add_node("income_below_threshold", 0.40);
/// network.add_noisy_or(
///     "eligible_for_senior_discount",
///     &[("age_over_65", 0.9), ("income_below_threshold", 0.8)],
///     0.0,
/// )?;
///
/// let mut engine = ProbabilisticEntailmentEngine::new(network);
/// engine.set_seed(5);
/// let entailments = engine.entail(&[
///     ("age_over_65", true),
///     ("income_below_threshold", true)
/// ]);
///
/// assert!(!entailments.is_empty());
/// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ProbabilisticEntailmentEngine {
    /// The underlying Bayesian network
    network: BayesianNetwork,
    /// Probability threshold for considering entailment
    threshold: f64,
    /// Number of Monte Carlo simulations for confidence intervals
    simulations: usize,
    /// Seed of the simulations (system entropy when unset)
    #[cfg_attr(feature = "serde", serde(default))]
    seed: Option<u64>,
}

impl ProbabilisticEntailmentEngine {
    /// Create a new probabilistic entailment engine
    pub fn new(network: BayesianNetwork) -> Self {
        Self {
            network,
            threshold: 0.5,
            simulations: 1000,
            seed: None,
        }
    }

    /// Seeds the Monte Carlo simulations so that the confidence intervals
    /// are reproducible (they are drawn from system entropy otherwise).
    pub fn set_seed(&mut self, seed: u64) {
        self.seed = Some(seed);
    }

    /// Create an engine with custom threshold
    pub fn with_threshold(network: BayesianNetwork, threshold: f64) -> Self {
        assert!(
            (0.0..=1.0).contains(&threshold),
            "Threshold must be between 0 and 1"
        );
        Self {
            network,
            threshold,
            simulations: 1000,
            seed: None,
        }
    }

    /// Set the number of Monte Carlo simulations
    pub fn set_simulations(&mut self, simulations: usize) {
        self.simulations = simulations;
    }

    /// Compute probabilistic entailments from evidence: every node outside
    /// the evidence whose exact posterior probability
    /// ([`BayesianNetwork::try_query`]) reaches the threshold, in order of
    /// id, with a Monte Carlo confidence interval. A node whose probability
    /// cannot be computed is left out.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::probabilistic::{ProbabilisticEntailmentEngine, BayesianNetwork};
    ///
    /// let mut network = BayesianNetwork::new();
    /// network.add_node("has_license", 0.70);
    /// network.set_cpt(
    ///     "can_practice_law",
    ///     &["has_license"],
    ///     &[(vec![true], 0.98), (vec![false], 0.0)],
    /// )?;
    ///
    /// let engine = ProbabilisticEntailmentEngine::new(network);
    /// let entailments = engine.entail(&[("has_license", true)]);
    ///
    /// assert!(entailments.iter().any(|e| e.proposition == "can_practice_law"));
    /// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
    /// ```
    pub fn entail(&self, evidence: &[(&str, bool)]) -> Vec<ProbabilisticEntailment> {
        let mut entailments = Vec::new();
        let evidence_vec: Vec<(String, bool)> =
            evidence.iter().map(|(k, v)| (k.to_string(), *v)).collect();

        // Nodes in order of id: the result does not depend on hash order.
        let mut node_ids: Vec<&String> = self.network.nodes().keys().collect();
        node_ids.sort();

        for node_id in node_ids {
            // Skip nodes that are in the evidence
            if evidence.iter().any(|(id, _)| id == node_id) {
                continue;
            }

            // A node whose probability cannot be computed from the network
            // (a missing table row, impossible evidence, ...) is not
            // entailed: nothing is claimed for it.
            let Ok(probability) = self.network.try_query(node_id, evidence) else {
                continue;
            };

            if probability >= self.threshold {
                let simulator = match self.seed {
                    Some(seed) => MonteCarloSimulator::with_seed(self.network.clone(), seed),
                    None => MonteCarloSimulator::new(self.network.clone()),
                };
                let Ok(sim_result) =
                    simulator.try_simulate_with_evidence(node_id, evidence, self.simulations)
                else {
                    continue;
                };

                let explanation = format!(
                    "Probability: {:.1}%, Category: {}, CI: ({:.2}, {:.2})",
                    probability * 100.0,
                    if probability >= 0.8 {
                        "High"
                    } else if probability >= 0.6 {
                        "Moderate"
                    } else {
                        "Low"
                    },
                    sim_result.confidence_interval.0,
                    sim_result.confidence_interval.1
                );

                entailments.push(ProbabilisticEntailment::new(
                    node_id.clone(),
                    probability,
                    sim_result.confidence_interval,
                    evidence_vec.clone(),
                    explanation,
                ));
            }
        }

        entailments
    }

    /// Get highly probable entailments (>= 0.8)
    pub fn highly_probable_entailments(
        &self,
        evidence: &[(&str, bool)],
    ) -> Vec<ProbabilisticEntailment> {
        self.entail(evidence)
            .into_iter()
            .filter(|e| e.is_highly_probable())
            .collect()
    }

    /// Get the underlying network
    pub fn network(&self) -> &BayesianNetwork {
        &self.network
    }

    /// Get the threshold
    pub fn threshold(&self) -> f64 {
        self.threshold
    }

    /// Get the number of simulations
    pub fn simulations(&self) -> usize {
        self.simulations
    }
}

/// Risk quantification for legal decisions
///
/// Assesses risk levels associated with legal decisions using
/// probabilistic analysis and Monte Carlo simulation.
///
/// # Examples
///
/// ```
/// use legalis_core::probabilistic::{RiskQuantifier, BayesianNetwork};
///
/// let mut network = BayesianNetwork::new();
/// network.add_node("regulatory_compliance", 0.85);
/// network.add_node("financial_penalty_risk", 0.15);
/// network.add_noisy_or(
///     "overall_risk",
///     &[("regulatory_compliance", 0.05), ("financial_penalty_risk", 0.6)],
///     0.02,
/// )?;
///
/// let quantifier = RiskQuantifier::new(network);
/// let risk_level = quantifier.try_quantify_risk("overall_risk", &[
///     ("regulatory_compliance", false),
///     ("financial_penalty_risk", true)
/// ])?;
///
/// println!("Risk probability: {:.2}%", risk_level.risk_probability * 100.0);
/// assert!(risk_level.risk_probability > 0.0);
/// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct RiskQuantifier {
    /// The underlying Bayesian network
    network: BayesianNetwork,
    /// Number of simulations for risk assessment
    simulations: usize,
    /// Seed of the simulations (system entropy when unset)
    #[cfg_attr(feature = "serde", serde(default))]
    seed: Option<u64>,
}

/// Result of risk quantification
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct RiskLevel {
    /// Risk identifier
    pub risk_id: String,
    /// Probability of the risk occurring
    pub risk_probability: f64,
    /// Confidence interval for the risk
    pub confidence_interval: (f64, f64),
    /// Risk category (Low, Moderate, High, Critical)
    pub category: RiskCategory,
    /// Explanation of the risk assessment
    pub explanation: String,
}

/// Risk category classification
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum RiskCategory {
    /// Low risk (< 0.25)
    Low,
    /// Moderate risk (0.25 - 0.5)
    Moderate,
    /// High risk (0.5 - 0.75)
    High,
    /// Critical risk (>= 0.75)
    Critical,
}

impl RiskCategory {
    /// The category of a probability; `None` for `NaN` (a probability that
    /// could not be computed has no category).
    #[must_use]
    pub fn try_from_probability(probability: f64) -> Option<Self> {
        match probability {
            p if p.is_nan() => None,
            p if p >= 0.75 => Some(RiskCategory::Critical),
            p if p >= 0.5 => Some(RiskCategory::High),
            p if p >= 0.25 => Some(RiskCategory::Moderate),
            _ => Some(RiskCategory::Low),
        }
    }

    /// Get risk category from probability. `NaN` gives `Low`, as in 0.1.6,
    /// although nothing is known about such a risk;
    /// [`RiskCategory::try_from_probability`] returns `None` for it.
    #[deprecated(
        since = "0.1.7",
        note = "NaN is categorised Low; use RiskCategory::try_from_probability"
    )]
    pub fn from_probability(probability: f64) -> Self {
        Self::try_from_probability(probability).unwrap_or(RiskCategory::Low)
    }

    /// Get human-readable description
    pub fn description(&self) -> &str {
        match self {
            RiskCategory::Low => "Low risk - proceed with normal monitoring",
            RiskCategory::Moderate => "Moderate risk - enhanced monitoring recommended",
            RiskCategory::High => "High risk - immediate attention required",
            RiskCategory::Critical => "Critical risk - urgent action needed",
        }
    }
}

impl RiskLevel {
    /// Create a new risk level. A `NaN` probability gets the category
    /// `Low`, as in 0.1.6; [`RiskLevel::try_new`] refuses it.
    #[deprecated(
        since = "0.1.7",
        note = "a NaN probability is categorised Low; use RiskLevel::try_new"
    )]
    pub fn new(
        risk_id: impl Into<String>,
        risk_probability: f64,
        confidence_interval: (f64, f64),
        explanation: impl Into<String>,
    ) -> Self {
        let category =
            RiskCategory::try_from_probability(risk_probability).unwrap_or(RiskCategory::Low);
        Self::with_category(
            risk_id,
            risk_probability,
            confidence_interval,
            category,
            explanation,
        )
    }

    /// A risk level, or `None` for a `NaN` probability (which has no
    /// category).
    #[must_use]
    pub fn try_new(
        risk_id: impl Into<String>,
        risk_probability: f64,
        confidence_interval: (f64, f64),
        explanation: impl Into<String>,
    ) -> Option<Self> {
        let category = RiskCategory::try_from_probability(risk_probability)?;
        Some(Self::with_category(
            risk_id,
            risk_probability,
            confidence_interval,
            category,
            explanation,
        ))
    }

    fn with_category(
        risk_id: impl Into<String>,
        risk_probability: f64,
        confidence_interval: (f64, f64),
        category: RiskCategory,
        explanation: impl Into<String>,
    ) -> Self {
        Self {
            risk_id: risk_id.into(),
            risk_probability,
            confidence_interval,
            category,
            explanation: explanation.into(),
        }
    }

    /// Check if risk is acceptable (< 0.5)
    pub fn is_acceptable(&self) -> bool {
        self.risk_probability < 0.5
    }

    /// Check if risk requires immediate action
    pub fn requires_immediate_action(&self) -> bool {
        matches!(self.category, RiskCategory::High | RiskCategory::Critical)
    }
}

impl RiskQuantifier {
    /// Create a new risk quantifier
    pub fn new(network: BayesianNetwork) -> Self {
        Self {
            network,
            simulations: 5000,
            seed: None,
        }
    }

    /// Seeds the Monte Carlo simulations so that the confidence intervals
    /// are reproducible (they are drawn from system entropy otherwise).
    pub fn set_seed(&mut self, seed: u64) {
        self.seed = Some(seed);
    }

    /// Create a quantifier with custom simulation count
    pub fn with_simulations(network: BayesianNetwork, simulations: usize) -> Self {
        Self {
            network,
            simulations,
            seed: None,
        }
    }

    /// Quantify risk for a specific risk proposition.
    ///
    /// The same as [`RiskQuantifier::try_quantify_risk`], except that when
    /// the risk cannot be computed the level has probability `NaN`, the
    /// error in its explanation, and the category `Low` (as in 0.1.6;
    /// nothing is known about the risk).
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::probabilistic::{RiskQuantifier, BayesianNetwork, RiskCategory};
    ///
    /// let mut network = BayesianNetwork::new();
    /// network.add_node("lawsuit_risk", 0.30);
    ///
    /// let quantifier = RiskQuantifier::new(network);
    /// let risk = quantifier.try_quantify_risk("lawsuit_risk", &[])?;
    ///
    /// assert_eq!(risk.category, RiskCategory::Moderate);
    /// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "an uncomputable risk is categorised Low; use RiskQuantifier::try_quantify_risk"
    )]
    pub fn quantify_risk(&self, risk_id: &str, evidence: &[(&str, bool)]) -> RiskLevel {
        match self.try_quantify_risk(risk_id, evidence) {
            Ok(level) => level,
            Err(error) => RiskLevel::with_category(
                risk_id,
                f64::NAN,
                (f64::NAN, f64::NAN),
                RiskCategory::Low,
                format!("Risk not computed: {error}"),
            ),
        }
    }

    /// Quantifies a risk: the exact posterior probability
    /// ([`BayesianNetwork::try_query`]) with a Monte Carlo confidence
    /// interval.
    ///
    /// # Errors
    ///
    /// [`NetworkError`] when the probability cannot be computed.
    pub fn try_quantify_risk(
        &self,
        risk_id: &str,
        evidence: &[(&str, bool)],
    ) -> Result<RiskLevel, NetworkError> {
        let probability = self.network.try_query(risk_id, evidence)?;

        let simulator = match self.seed {
            Some(seed) => MonteCarloSimulator::with_seed(self.network.clone(), seed),
            None => MonteCarloSimulator::new(self.network.clone()),
        };
        let sim_result =
            simulator.try_simulate_with_evidence(risk_id, evidence, self.simulations)?;

        let category = RiskCategory::try_from_probability(probability).ok_or_else(|| {
            NetworkError::InvalidProbability {
                context: format!("risk {risk_id}"),
                value: probability,
            }
        })?;
        let explanation = format!(
            "{} - Probability: {:.1}%, CI: ({:.2}, {:.2})",
            category.description(),
            probability * 100.0,
            sim_result.confidence_interval.0,
            sim_result.confidence_interval.1
        );

        Ok(RiskLevel::with_category(
            risk_id,
            probability,
            sim_result.confidence_interval,
            category,
            explanation,
        ))
    }

    /// Assess multiple risks simultaneously (an uncomputable risk is
    /// categorised `Low`, see [`RiskQuantifier::quantify_risk`]).
    #[deprecated(
        since = "0.1.7",
        note = "an uncomputable risk is categorised Low; use RiskQuantifier::try_assess_risks"
    )]
    #[allow(deprecated)]
    pub fn assess_risks(&self, risk_ids: &[&str], evidence: &[(&str, bool)]) -> Vec<RiskLevel> {
        risk_ids
            .iter()
            .map(|risk_id| self.quantify_risk(risk_id, evidence))
            .collect()
    }

    /// Every risk quantified with [`RiskQuantifier::try_quantify_risk`], in
    /// the order given.
    pub fn try_assess_risks(
        &self,
        risk_ids: &[&str],
        evidence: &[(&str, bool)],
    ) -> Vec<Result<RiskLevel, NetworkError>> {
        risk_ids
            .iter()
            .map(|risk_id| self.try_quantify_risk(risk_id, evidence))
            .collect()
    }

    /// Get high-priority risks (High or Critical). A risk that cannot be
    /// computed is silently left out (it is categorised `Low`).
    #[deprecated(
        since = "0.1.7",
        note = "drops risks that cannot be computed; use RiskQuantifier::try_high_priority_risks"
    )]
    #[allow(deprecated)]
    pub fn high_priority_risks(
        &self,
        risk_ids: &[&str],
        evidence: &[(&str, bool)],
    ) -> Vec<RiskLevel> {
        self.assess_risks(risk_ids, evidence)
            .into_iter()
            .filter(|r| r.requires_immediate_action())
            .collect()
    }

    /// The risks that are High or Critical.
    ///
    /// # Errors
    ///
    /// The first [`NetworkError`] of a risk that cannot be computed: its
    /// priority is unknown.
    pub fn try_high_priority_risks(
        &self,
        risk_ids: &[&str],
        evidence: &[(&str, bool)],
    ) -> Result<Vec<RiskLevel>, NetworkError> {
        let mut out = Vec::new();
        for level in self.try_assess_risks(risk_ids, evidence) {
            let level = level?;
            if level.requires_immediate_action() {
                out.push(level);
            }
        }
        Ok(out)
    }

    /// Get the underlying network
    pub fn network(&self) -> &BayesianNetwork {
        &self.network
    }

    /// Get the number of simulations
    pub fn simulations(&self) -> usize {
        self.simulations
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bayesian_node_creation() {
        let node = BayesianNode::new("test", 0.7);
        assert_eq!(node.id, "test");
        assert_eq!(node.prior, 0.7);
        assert!(node.parents.is_empty());
    }

    #[test]
    fn test_bayesian_network_basic() {
        let mut network = BayesianNetwork::new();
        network.add_node("A", 0.6);
        assert_eq!(network.node_count(), 1);
        assert!(network.contains_node("A"));
    }

    #[test]
    fn test_conditional_probability() {
        let mut network = BayesianNetwork::new();
        network.add_node("parent", 0.7);
        assert!(
            network
                .set_cpt(
                    "child",
                    &["parent"],
                    &[(vec![true], 0.9), (vec![false], 0.2)]
                )
                .is_ok()
        );

        let prob = network.query("child", &[("parent", true)]);
        assert!((prob - 0.9).abs() < 0.001);
    }

    #[test]
    fn test_probabilistic_evaluator() {
        let mut network = BayesianNetwork::new();
        network.add_node("condition", 0.8);

        let evaluator = ProbabilisticEvaluator::new(network);
        let evidence: &[(&str, bool)] = &[];
        let result = evaluator.evaluate("condition", evidence);

        assert!(result.outcome);
        assert!((result.confidence - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_probabilistic_result_confidence_levels() {
        let high = ProbabilisticResult::new(true, 0.95, "test");
        assert_eq!(high.confidence_level(), "Very High");
        assert!(high.is_highly_confident());

        let low = ProbabilisticResult::new(false, 0.3, "test");
        assert_eq!(low.confidence_level(), "Very Low");
        assert!(low.is_uncertain());
    }

    #[test]
    fn test_network_node_removal() {
        let mut network = BayesianNetwork::new();
        network.add_node("temp", 0.5);
        assert!(network.contains_node("temp"));

        network.remove_node("temp");
        assert!(!network.contains_node("temp"));
    }

    #[test]
    fn test_evaluator_threshold() {
        let mut network = BayesianNetwork::new();
        network.add_node("test", 0.6);

        let mut evaluator = ProbabilisticEvaluator::with_threshold(network, 0.7);
        assert_eq!(evaluator.threshold(), 0.7);

        evaluator.set_threshold(0.5);
        assert_eq!(evaluator.threshold(), 0.5);
    }

    #[test]
    fn test_monte_carlo_simulation() {
        let mut network = BayesianNetwork::new();
        network.add_node("condition", 0.75);

        let simulator = MonteCarloSimulator::with_seed(network, 42);
        let result = simulator.simulate("condition", 1000);

        assert_eq!(result.iterations, 1000);
        assert!(result.mean > 0.5 && result.mean < 1.0);
        assert!(result.std_dev >= 0.0);
        assert_eq!(result.distribution.len(), 10);
    }

    #[test]
    fn test_monte_carlo_with_evidence() {
        let mut network = BayesianNetwork::new();
        network.add_node("parent", 0.8);
        assert!(
            network
                .set_cpt(
                    "child",
                    &["parent"],
                    &[(vec![true], 0.9), (vec![false], 0.2)]
                )
                .is_ok()
        );

        let simulator = MonteCarloSimulator::with_seed(network, 42);
        let result = simulator.simulate_with_evidence("child", &[("parent", true)], 500);

        assert_eq!(result.iterations, 500);
        assert!(result.mean > 0.7);
    }

    #[test]
    fn test_simulation_result_helpers() {
        let result = SimulationResult::new(1000, 0.75, 0.05, 0.5, 0.95, (0.70, 0.80), vec![]);

        assert!(result.is_significant());
        assert!((result.confidence_width() - 0.10).abs() < 0.001);
        assert!((result.coefficient_of_variation() - 0.0667).abs() < 0.001);
    }

    #[test]
    fn test_simulator_seed() {
        let mut network = BayesianNetwork::new();
        network.add_node("test", 0.5);

        let simulator = MonteCarloSimulator::with_seed(network, 123);
        assert_eq!(simulator.seed(), Some(123));
    }

    #[test]
    fn test_probabilistic_entailment_creation() {
        let entailment = ProbabilisticEntailment::new(
            "test_proposition",
            0.85,
            (0.80, 0.90),
            vec![("evidence".to_string(), true)],
            "Test explanation",
        );

        assert_eq!(entailment.proposition, "test_proposition");
        assert!(entailment.is_highly_probable());
        assert!(!entailment.is_uncertain());
        assert_eq!(entailment.probability_category(), "High");
    }

    #[test]
    fn test_probabilistic_entailment_engine() {
        let mut network = BayesianNetwork::new();
        network.add_node("condition_a", 0.7);
        assert!(
            network
                .set_cpt(
                    "conclusion",
                    &["condition_a"],
                    &[(vec![true], 0.9), (vec![false], 0.1)]
                )
                .is_ok()
        );

        let engine = ProbabilisticEntailmentEngine::new(network);
        let entailments = engine.entail(&[("condition_a", true)]);

        assert!(!entailments.is_empty());
        assert!(entailments.iter().any(|e| e.proposition == "conclusion"));
    }

    #[test]
    fn test_highly_probable_entailments() {
        let mut network = BayesianNetwork::new();
        network.add_node("low_prob", 0.3);
        network.add_node("high_prob", 0.9);

        let engine = ProbabilisticEntailmentEngine::new(network);
        let high = engine.highly_probable_entailments(&[]);

        assert!(high.iter().any(|e| e.proposition == "high_prob"));
        assert!(!high.iter().any(|e| e.proposition == "low_prob"));
    }

    #[test]
    fn test_risk_category_from_probability() {
        assert_eq!(
            RiskCategory::try_from_probability(0.1),
            Some(RiskCategory::Low)
        );
        assert_eq!(
            RiskCategory::try_from_probability(0.3),
            Some(RiskCategory::Moderate)
        );
        assert_eq!(
            RiskCategory::try_from_probability(0.6),
            Some(RiskCategory::High)
        );
        assert_eq!(
            RiskCategory::try_from_probability(0.8),
            Some(RiskCategory::Critical)
        );
        // Review finding: NaN needs no new enum variant; it has no category.
        assert_eq!(RiskCategory::try_from_probability(f64::NAN), None);
        assert!(RiskLevel::try_new("r", f64::NAN, (0.0, 1.0), "x").is_none());
    }

    #[test]
    fn test_risk_quantifier() {
        let mut network = BayesianNetwork::new();
        network.add_node("compliance_risk", 0.35);

        let quantifier = RiskQuantifier::new(network);
        let risk = quantifier
            .try_quantify_risk("compliance_risk", &[])
            .unwrap();

        assert_eq!(risk.risk_id, "compliance_risk");
        assert_eq!(risk.category, RiskCategory::Moderate);
        assert!(risk.is_acceptable());
        assert!(!risk.requires_immediate_action());
    }

    #[test]
    fn test_risk_assessment_multiple() {
        let mut network = BayesianNetwork::new();
        network.add_node("risk_a", 0.2);
        network.add_node("risk_b", 0.8);

        let quantifier = RiskQuantifier::new(network);
        let risks: Vec<RiskLevel> = quantifier
            .try_assess_risks(&["risk_a", "risk_b"], &[])
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();

        assert_eq!(risks.len(), 2);
        assert!(risks[0].is_acceptable());
        assert!(risks[1].requires_immediate_action());
    }

    #[test]
    fn test_high_priority_risks() {
        let mut network = BayesianNetwork::new();
        network.add_node("low_risk", 0.1);
        network.add_node("high_risk", 0.7);

        let quantifier = RiskQuantifier::new(network);
        let high_priority = quantifier
            .try_high_priority_risks(&["low_risk", "high_risk"], &[])
            .unwrap();

        assert_eq!(high_priority.len(), 1);
        assert_eq!(high_priority[0].risk_id, "high_risk");
        // An unknown risk is an error, not silently left out.
        assert!(
            quantifier
                .try_high_priority_risks(&["ghost", "high_risk"], &[])
                .is_err()
        );
        #[allow(deprecated)]
        let old = quantifier.high_priority_risks(&["ghost", "high_risk"], &[]);
        assert_eq!(old.len(), 1);
    }
}

#[cfg(test)]
mod tests_inference;
