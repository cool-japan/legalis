//! Rule Learning & Discovery
//!
//! This module provides machine learning capabilities for discovering legal rules,
//! including inductive logic programming, case-based reasoning, anomaly detection,
//! and statute clustering.
//!
//! # Features
//!
//! - **Inductive Logic Programming**: Learn new rules from examples
//! - **Case-Based Reasoning**: Derive conclusions from similar precedents
//! - **Anomaly Detection**: Identify unusual or inconsistent statute patterns
//! - **Statute Clustering**: Group similar statutes for analysis
//! - **Rule Synthesis**: Generate new rules from positive/negative examples
//!
//! # Examples
//!
//! ```
//! use legalis_core::*;
//! use legalis_core::rule_learning::*;
//!
//! // Learn rules from examples
//! let learner = InductiveLearner::new();
//! let positive_examples = vec![
//!     Statute::new("S1", "Example 1", Effect::grant("benefit"))
//!         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
//! ];
//! let learned_rule = learner.learn_from_examples(&positive_examples, &[]);
//! assert!(learned_rule.is_some());
//! ```

use crate::{Condition, Statute, case_law::Case};
use std::collections::{HashMap, HashSet};

/// Inductive logic programming learner for discovering legal rules
///
/// # Example
///
/// ```
/// use legalis_core::*;
/// use legalis_core::rule_learning::InductiveLearner;
///
/// let learner = InductiveLearner::new();
/// let examples = vec![
///     Statute::new("S1", "Senior Benefit", Effect::grant("pension"))
///         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
/// ];
/// let rule = learner.learn_from_examples(&examples, &[]);
/// assert!(rule.is_some());
/// ```
#[derive(Debug, Clone)]
pub struct InductiveLearner {
    /// Minimum coverage threshold (0.0-1.0)
    min_coverage: f64,

    /// Maximum rule complexity (number of conditions)
    max_complexity: usize,
}

impl InductiveLearner {
    /// Create a new inductive learner with default parameters
    pub fn new() -> Self {
        Self {
            min_coverage: 0.7,
            max_complexity: 5,
        }
    }

    /// Set minimum coverage threshold
    pub fn with_min_coverage(mut self, coverage: f64) -> Self {
        self.min_coverage = coverage.clamp(0.0, 1.0);
        self
    }

    /// Set maximum rule complexity
    pub fn with_max_complexity(mut self, complexity: usize) -> Self {
        self.max_complexity = complexity;
        self
    }

    /// Learn a new rule from positive and negative examples.
    ///
    /// The rule is one conjunction of conditions found in the positive
    /// examples, learned by FOIL's greedy specialisation
    /// ([`InductiveLearner::foil_gain`]); `None` when there is no positive
    /// example, no condition to build on, or no conjunction of at most
    /// `max_complexity` conditions covers `min_coverage` of the positives
    /// (0.1.6 returned the first example's conditions even then).
    pub fn learn_from_examples(
        &self,
        positive: &[Statute],
        negative: &[Statute],
    ) -> Option<LearnedRule> {
        if positive.is_empty() {
            return None;
        }

        // Candidate literals: the conditions of the positive examples
        let patterns = self.extract_patterns(positive);

        // Find the conjunction that best separates positive from negative
        let best_pattern = self.find_best_pattern(&patterns, positive, negative)?;

        // Calculate coverage and confidence
        let coverage = self.calculate_coverage(&best_pattern, positive);
        let confidence = self.calculate_confidence(&best_pattern, positive, negative);

        Some(LearnedRule {
            conditions: best_pattern,
            coverage,
            confidence,
            positive_count: positive.len(),
            negative_count: negative.len(),
        })
    }

    /// Extract common patterns from statutes
    fn extract_patterns(&self, statutes: &[Statute]) -> Vec<Vec<Condition>> {
        let mut patterns = Vec::new();

        // Extract all conditions from all statutes
        for statute in statutes {
            if !statute.preconditions.is_empty() {
                patterns.push(statute.preconditions.clone());
            }
        }

        patterns
    }

    /// FOIL's information gain for adding a literal to a clause (Quinlan,
    /// "Learning Logical Definitions from Relations", Machine Learning 5,
    /// 1990, eq. 1): `t * (log2(p1 / (p1 + n1)) - log2(p0 / (p0 + n0)))`,
    /// where the clause covers `p0` positive and `n0` negative examples
    /// before and `p1`, `n1` after, and `t` positive examples are covered
    /// both before and after (for a propositional literal, `t = p1`).
    /// `None` when `p0` or `p1` is zero (the logarithm is undefined; such a
    /// literal covers no positive example).
    pub fn foil_gain(p0: usize, n0: usize, p1: usize, n1: usize, t: usize) -> Option<f64> {
        if p0 == 0 || p1 == 0 {
            return None;
        }
        let before = (p0 as f64 / (p0 + n0) as f64).log2();
        let after = (p1 as f64 / (p1 + n1) as f64).log2();
        Some(t as f64 * (after - before))
    }

    /// Find the conjunction of conditions that best separates the positive
    /// from the negative examples.
    ///
    /// FOIL (Quinlan 1990): start from the empty conjunction, which covers
    /// everything; while it still covers a negative example, add the
    /// literal (a condition of the positive examples, compared
    /// structurally) of greatest [`InductiveLearner::foil_gain`], provided
    /// the result still covers at least `min_coverage` of the positives,
    /// up to `max_complexity` literals; ties go to the literal seen first.
    /// When no negative example is covered (or none was given) the
    /// conjunction is specialised further to the most specific one that
    /// keeps the required coverage, adding the literal that keeps most
    /// positives, so the rule says something. `None` for an empty
    /// conjunction (nothing was learned).
    fn find_best_pattern(
        &self,
        patterns: &[Vec<Condition>],
        positive: &[Statute],
        negative: &[Statute],
    ) -> Option<Vec<Condition>> {
        if patterns.is_empty() || positive.is_empty() || self.max_complexity == 0 {
            return None;
        }

        // Distinct literals in order of first appearance
        let mut literals: Vec<&Condition> = Vec::new();
        for condition in patterns.iter().flatten() {
            if !literals.contains(&condition) {
                literals.push(condition);
            }
        }

        let required = (self.min_coverage * positive.len() as f64).ceil().max(1.0) as usize;
        let mut clause: Vec<Condition> = Vec::new();
        let mut pos: Vec<&Statute> = positive.iter().collect();
        let mut neg: Vec<&Statute> = negative.iter().collect();
        let has = |statute: &Statute, literal: &Condition| statute.preconditions.contains(literal);

        while clause.len() < self.max_complexity {
            let (p0, n0) = (pos.len(), neg.len());
            let mut best: Option<(&Condition, f64)> = None;
            for literal in &literals {
                if clause.contains(literal) {
                    continue;
                }
                let p1 = pos.iter().filter(|s| has(s, literal)).count();
                if p1 < required {
                    continue;
                }
                let n1 = neg.iter().filter(|s| has(s, literal)).count();
                let score = if n0 > 0 {
                    // Specialisation phase: FOIL gain, must be positive.
                    match Self::foil_gain(p0, n0, p1, n1, p1) {
                        Some(gain) if gain > 1e-12 => gain,
                        _ => continue,
                    }
                } else {
                    // Description phase: keep as many positives as possible.
                    p1 as f64
                };
                if best.is_none_or(|(_, b)| score > b) {
                    best = Some((literal, score));
                }
            }
            let Some((chosen, _)) = best else { break };
            clause.push(chosen.clone());
            pos.retain(|s| has(s, chosen));
            neg.retain(|s| has(s, chosen));
        }

        if clause.is_empty() || pos.len() < required {
            None
        } else {
            Some(clause)
        }
    }

    /// Calculate coverage of a pattern over examples
    fn calculate_coverage(&self, pattern: &[Condition], examples: &[Statute]) -> f64 {
        if examples.is_empty() {
            return 0.0;
        }

        let covered = examples
            .iter()
            .filter(|statute| self.pattern_matches(&statute.preconditions, pattern))
            .count();

        covered as f64 / examples.len() as f64
    }

    /// Calculate confidence (precision) of a pattern
    fn calculate_confidence(
        &self,
        pattern: &[Condition],
        positive: &[Statute],
        negative: &[Statute],
    ) -> f64 {
        let true_positives = positive
            .iter()
            .filter(|statute| self.pattern_matches(&statute.preconditions, pattern))
            .count();

        let false_positives = negative
            .iter()
            .filter(|statute| self.pattern_matches(&statute.preconditions, pattern))
            .count();

        let total = true_positives + false_positives;
        if total == 0 {
            return 0.0;
        }

        true_positives as f64 / total as f64
    }

    /// Check if statute conditions match a pattern
    fn pattern_matches(&self, conditions: &[Condition], pattern: &[Condition]) -> bool {
        // Simple pattern matching - check if all pattern conditions are present
        pattern.iter().all(|p| conditions.contains(p))
    }
}

impl Default for InductiveLearner {
    fn default() -> Self {
        Self::new()
    }
}

/// A rule learned from examples
#[derive(Debug, Clone)]
pub struct LearnedRule {
    /// The learned conditions
    pub conditions: Vec<Condition>,

    /// Coverage of positive examples (0.0-1.0)
    pub coverage: f64,

    /// Confidence/precision (0.0-1.0)
    pub confidence: f64,

    /// Number of positive examples
    pub positive_count: usize,

    /// Number of negative examples
    pub negative_count: usize,
}

impl LearnedRule {
    /// Check if this rule is high quality
    pub fn is_high_quality(&self) -> bool {
        self.coverage >= 0.7 && self.confidence >= 0.8
    }

    /// Get quality score (combines coverage and confidence)
    pub fn quality_score(&self) -> f64 {
        (self.coverage + self.confidence) / 2.0
    }
}

/// Case-based reasoner for deriving conclusions from similar precedents
///
/// # Example
///
/// ```
/// use legalis_core::*;
/// use legalis_core::case_law::*;
/// use legalis_core::rule_learning::CaseBasedReasoner;
///
/// let reasoner = CaseBasedReasoner::new().with_threshold(0.3); // Lower threshold
/// let case1 = Case::new("Case1", "Landmark v. State", 2020, Court::Supreme, "US")
///     .with_facts("Senior citizen denied benefits due to age")
///     .with_holding("Benefits must be granted");
///
/// let case2 = Case::new("Case2", "Similar v. State", 2021, Court::Supreme, "US")
///     .with_facts("Senior person denied benefits due to age")
///     .with_holding("Benefits must be granted");
///
/// let similar_cases = reasoner.find_similar_cases(&case2, &[case1.clone()], 3);
/// assert!(similar_cases.len() > 0);
/// ```
#[derive(Debug, Clone)]
pub struct CaseBasedReasoner {
    /// Similarity threshold (0.0-1.0)
    similarity_threshold: f64,
}

impl CaseBasedReasoner {
    /// Create a new case-based reasoner
    pub fn new() -> Self {
        Self {
            similarity_threshold: 0.5,
        }
    }

    /// Set similarity threshold
    pub fn with_threshold(mut self, threshold: f64) -> Self {
        self.similarity_threshold = threshold.clamp(0.0, 1.0);
        self
    }

    /// Find similar cases from a case base
    pub fn find_similar_cases(
        &self,
        query_case: &Case,
        case_base: &[Case],
        k: usize,
    ) -> Vec<SimilarCase> {
        let mut similarities: Vec<_> = case_base
            .iter()
            .map(|case| {
                let similarity = self.calculate_similarity(query_case, case);
                SimilarCase {
                    case: case.clone(),
                    similarity,
                }
            })
            .filter(|sc| sc.similarity >= self.similarity_threshold)
            .collect();

        // Sort by similarity (highest first)
        similarities.sort_by(|a, b| {
            b.similarity
                .partial_cmp(&a.similarity)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // Return top k
        similarities.into_iter().take(k).collect()
    }

    /// Derive a conclusion from similar cases
    pub fn derive_conclusion(&self, similar_cases: &[SimilarCase]) -> Option<String> {
        if similar_cases.is_empty() {
            return None;
        }

        // Find the most common holding among similar cases
        let mut holding_counts: HashMap<String, usize> = HashMap::new();

        for similar in similar_cases {
            *holding_counts
                .entry(similar.case.holding.clone())
                .or_insert(0) += 1;
        }

        holding_counts
            .into_iter()
            .max_by_key(|(_, count)| *count)
            .map(|(holding, _)| holding)
    }

    /// Calculate similarity between two cases
    fn calculate_similarity(&self, case1: &Case, case2: &Case) -> f64 {
        let mut score = 0.0;
        let mut total = 0.0;

        // Court similarity (30% weight)
        if case1.court == case2.court {
            score += 0.3;
        }
        total += 0.3;

        // Facts similarity (40% weight)
        let facts_sim = self.text_similarity(&case1.facts, &case2.facts);
        score += facts_sim * 0.4;
        total += 0.4;

        // Holding similarity (30% weight)
        let holding_sim = self.text_similarity(&case1.holding, &case2.holding);
        score += holding_sim * 0.3;
        total += 0.3;

        if total > 0.0 { score / total } else { 0.0 }
    }

    /// Calculate text similarity using simple token overlap
    fn text_similarity(&self, text1: &str, text2: &str) -> f64 {
        let lower1 = text1.to_lowercase();
        let lower2 = text2.to_lowercase();

        let tokens1: HashSet<_> = lower1.split_whitespace().collect();
        let tokens2: HashSet<_> = lower2.split_whitespace().collect();

        if tokens1.is_empty() || tokens2.is_empty() {
            return 0.0;
        }

        let intersection = tokens1.intersection(&tokens2).count();
        let union = tokens1.union(&tokens2).count();

        if union == 0 {
            0.0
        } else {
            intersection as f64 / union as f64
        }
    }
}

impl Default for CaseBasedReasoner {
    fn default() -> Self {
        Self::new()
    }
}

/// A case with similarity score
#[derive(Debug, Clone)]
pub struct SimilarCase {
    /// The similar case
    pub case: Case,

    /// Similarity score (0.0-1.0)
    pub similarity: f64,
}

/// Anomaly detector for identifying unusual statute patterns
///
/// # Example
///
/// ```
/// use legalis_core::*;
/// use legalis_core::rule_learning::AnomalyDetector;
///
/// let detector = AnomalyDetector::new();
/// let statutes = vec![
///     Statute::new("S1", "Normal", Effect::grant("benefit"))
///         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
///     Statute::new("S2", "Unusual", Effect::revoke("benefit"))
///         .with_precondition(Condition::age(ComparisonOp::LessThan, 18)),
/// ];
///
/// let anomalies = detector.detect_anomalies(&statutes);
/// assert!(anomalies.len() <= statutes.len());
/// ```
#[derive(Debug, Clone)]
pub struct AnomalyDetector {
    /// Anomaly threshold (higher = stricter)
    threshold: f64,
}

impl AnomalyDetector {
    /// Create a new anomaly detector
    pub fn new() -> Self {
        Self { threshold: 2.0 }
    }

    /// Set anomaly threshold (standard deviations from mean)
    pub fn with_threshold(mut self, threshold: f64) -> Self {
        self.threshold = threshold.max(0.0);
        self
    }

    /// Detect anomalies in a set of statutes
    pub fn detect_anomalies(&self, statutes: &[Statute]) -> Vec<Anomaly> {
        let mut anomalies = Vec::new();

        // Detect unusual condition counts
        let condition_counts: Vec<_> = statutes.iter().map(|s| s.preconditions.len()).collect();
        let unusual_counts = self.find_outliers(&condition_counts);

        for (idx, statute) in statutes.iter().enumerate() {
            let mut reasons = Vec::new();

            // Check condition count
            if unusual_counts.contains(&idx) {
                reasons.push(format!(
                    "Unusual number of conditions: {} (most statutes have fewer)",
                    statute.preconditions.len()
                ));
            }

            // Check for rare effect types
            if self.is_rare_effect(statute, statutes) {
                reasons.push(format!(
                    "Rare effect type: {:?}",
                    statute.effect.effect_type
                ));
            }

            // Check for contradictory conditions
            if self.has_contradictory_conditions(statute) {
                reasons.push(
                    "Preconditions contradict each other (they can never all hold)".to_string(),
                );
            }

            if !reasons.is_empty() {
                anomalies.push(Anomaly {
                    statute_id: statute.id.clone(),
                    anomaly_score: self.calculate_anomaly_score(&reasons),
                    reasons,
                });
            }
        }

        anomalies
    }

    /// Find outliers using standard deviation
    fn find_outliers(&self, values: &[usize]) -> HashSet<usize> {
        if values.len() < 3 {
            return HashSet::new();
        }

        let mean = values.iter().sum::<usize>() as f64 / values.len() as f64;
        let variance = values
            .iter()
            .map(|&v| {
                let diff = v as f64 - mean;
                diff * diff
            })
            .sum::<f64>()
            / values.len() as f64;
        let std_dev = variance.sqrt();

        if std_dev == 0.0 {
            return HashSet::new();
        }

        values
            .iter()
            .enumerate()
            .filter(|&(_, &v)| {
                let z_score = ((v as f64 - mean) / std_dev).abs();
                z_score > self.threshold
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    /// Check if effect type is rare
    fn is_rare_effect(&self, statute: &Statute, all_statutes: &[Statute]) -> bool {
        let effect_count = all_statutes
            .iter()
            .filter(|s| s.effect.effect_type == statute.effect.effect_type)
            .count();

        let ratio = effect_count as f64 / all_statutes.len() as f64;
        ratio < 0.1 // Less than 10% is considered rare
    }

    /// Whether the statute's preconditions can never all hold at once.
    ///
    /// Decided exactly: the conditions are checked for joint satisfiability
    /// over representative contexts (the entailment machinery of
    /// [`quantum::entailment`](crate::quantum::entailment)), so every
    /// operator of every numeric condition is considered (`age >= 65`
    /// with `age < 60`, `age > 30` with `age <= 20`, `age == 18` with
    /// `age == 21`, `income > 100` with `income < 50`, ...), as are
    /// attributes, `And`/`Or`/`Not`. Conditions of a kind the check does
    /// not support (patterns, calculations, thresholds, fuzzy and
    /// temporal conditions) are left out of the check, which is sound: if
    /// the supported ones cannot hold together neither can all of them.
    ///
    /// # Errors
    ///
    /// A description of why the question could not be decided (the search
    /// space of representative contexts was too large).
    pub fn try_has_contradictory_conditions(&self, statute: &Statute) -> Result<bool, String> {
        use crate::quantum::entailment::{Conjunction, joint_model};
        let supported: Vec<&Condition> = statute
            .preconditions
            .iter()
            .filter(|c| {
                joint_model(&[&Conjunction {
                    positive: vec![*c],
                    negative: Vec::new(),
                }])
                .is_ok()
            })
            .collect();
        let conjunction = Conjunction {
            positive: supported,
            negative: Vec::new(),
        };
        joint_model(&[&conjunction])
            .map(|witness| witness.is_none())
            .map_err(|e| e.to_string())
    }

    /// [`AnomalyDetector::try_has_contradictory_conditions`], where
    /// "could not decide" counts as not contradictory.
    fn has_contradictory_conditions(&self, statute: &Statute) -> bool {
        self.try_has_contradictory_conditions(statute)
            .unwrap_or(false)
    }

    /// Calculate anomaly score
    fn calculate_anomaly_score(&self, reasons: &[String]) -> f64 {
        // Simple scoring: more reasons = higher score
        reasons.len() as f64 / 3.0 // Normalize to roughly 0-1 range
    }
}

impl Default for AnomalyDetector {
    fn default() -> Self {
        Self::new()
    }
}

/// An detected anomaly in a statute
#[derive(Debug, Clone)]
pub struct Anomaly {
    /// ID of the anomalous statute
    pub statute_id: String,

    /// Anomaly score (higher = more anomalous)
    pub anomaly_score: f64,

    /// Reasons for flagging as anomaly
    pub reasons: Vec<String>,
}

/// Statute clusterer for grouping similar statutes
///
/// # Example
///
/// ```
/// use legalis_core::*;
/// use legalis_core::rule_learning::StatuteClusterer;
///
/// let clusterer = StatuteClusterer::new();
/// let statutes = vec![
///     Statute::new("S1", "Senior Benefit A", Effect::grant("pension"))
///         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
///     Statute::new("S2", "Senior Benefit B", Effect::grant("healthcare"))
///         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
/// ];
///
/// let clusters = clusterer.cluster(&statutes, 2);
/// assert!(clusters.len() <= 2);
/// ```
#[derive(Debug, Clone)]
pub struct StatuteClusterer {
    /// Similarity threshold of `are_similar`
    similarity_threshold: f64,
}

impl StatuteClusterer {
    /// Create a new clusterer
    pub fn new() -> Self {
        Self {
            similarity_threshold: 0.6,
        }
    }

    /// Set the similarity threshold of [`StatuteClusterer::are_similar`]
    /// (it does not affect [`StatuteClusterer::cluster`])
    pub fn with_threshold(mut self, threshold: f64) -> Self {
        self.similarity_threshold = threshold.clamp(0.0, 1.0);
        self
    }

    /// Cluster statutes into `k` clusters by k-medoids (PAM: Kaufman and
    /// Rousseeuw, *Finding Groups in Data*, 1990, ch. 2) on the Gower
    /// distance ([`StatuteClusterer::distance`]).
    ///
    /// BUILD picks the statute with least total distance to all others as
    /// the first medoid and then repeatedly the statute that lowers the
    /// total distance most; SWAP exchanges a medoid with a non-medoid
    /// while that lowers the total distance. Every statute joins the
    /// cluster of its nearest medoid, so **every statute is assigned**
    /// (0.1.6 dropped the statutes beyond the first `k` groups). `k` above
    /// the number of statutes is reduced to it. Ties go to the lower index,
    /// so the result is deterministic. The medoid is the first statute of
    /// its cluster and is described in `centroid_description`; clusters are
    /// ordered by their medoid's position in `statutes`.
    pub fn cluster(&self, statutes: &[Statute], k: usize) -> Vec<StatuteCluster> {
        if statutes.is_empty() || k == 0 {
            return Vec::new();
        }
        let n = statutes.len();
        let k = k.min(n);
        let distances = self.distance_matrix(statutes);
        let medoids = Self::pam(&distances, k);

        let mut members: Vec<Vec<usize>> = medoids.iter().map(|m| vec![*m]).collect();
        for (i, row) in distances.iter().enumerate() {
            if medoids.contains(&i) {
                continue;
            }
            let nearest = (0..medoids.len())
                .min_by(|a, b| {
                    row[medoids[*a]]
                        .partial_cmp(&row[medoids[*b]])
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap_or(0);
            members[nearest].push(i);
        }
        let mut order: Vec<usize> = (0..medoids.len()).collect();
        order.sort_by_key(|c| medoids[*c]);

        order
            .into_iter()
            .enumerate()
            .map(|(id, c)| {
                let cluster_statutes: Vec<Statute> =
                    members[c].iter().map(|i| statutes[*i].clone()).collect();
                let description = self.describe_cluster(&cluster_statutes);
                StatuteCluster {
                    id,
                    statutes: cluster_statutes,
                    centroid_description: description,
                }
            })
            .collect()
    }

    /// The Gower distance (Gower 1971) between two statutes in `[0, 1]`:
    /// the mean of four per-feature dissimilarities, each in `[0, 1]`:
    /// effect type (0 equal, 1 different), jurisdiction (likewise; two
    /// statutes without one are equal), the Jaccard distance of the sets of
    /// preconditions (0 for two empty sets), and the difference of the
    /// numbers of preconditions divided by `range`, the largest such
    /// difference in the data (0 when `range` is 0).
    pub fn distance(a: &Statute, b: &Statute, range: usize) -> f64 {
        let effect = if a.effect.effect_type == b.effect.effect_type {
            0.0
        } else {
            1.0
        };
        let jurisdiction = if a.jurisdiction == b.jurisdiction {
            0.0
        } else {
            1.0
        };
        let mut distinct: Vec<&Condition> = Vec::new();
        for c in a.preconditions.iter().chain(&b.preconditions) {
            if !distinct.contains(&c) {
                distinct.push(c);
            }
        }
        let shared = distinct
            .iter()
            .filter(|c| a.preconditions.contains(c) && b.preconditions.contains(c))
            .count();
        let conditions = if distinct.is_empty() {
            0.0
        } else {
            1.0 - shared as f64 / distinct.len() as f64
        };
        let count = if range == 0 {
            0.0
        } else {
            a.preconditions.len().abs_diff(b.preconditions.len()) as f64 / range as f64
        };
        (effect + jurisdiction + conditions + count) / 4.0
    }

    fn distance_matrix(&self, statutes: &[Statute]) -> Vec<Vec<f64>> {
        let counts = statutes.iter().map(|s| s.preconditions.len());
        let range = counts.clone().max().unwrap_or(0) - counts.min().unwrap_or(0);
        statutes
            .iter()
            .map(|a| {
                statutes
                    .iter()
                    .map(|b| Self::distance(a, b, range))
                    .collect()
            })
            .collect()
    }

    /// Total distance of every point to its nearest medoid.
    fn total_cost(distances: &[Vec<f64>], medoids: &[usize]) -> f64 {
        (0..distances.len())
            .map(|i| {
                medoids
                    .iter()
                    .map(|m| distances[i][*m])
                    .fold(f64::INFINITY, f64::min)
            })
            .sum()
    }

    /// PAM: BUILD then SWAP.
    fn pam(distances: &[Vec<f64>], k: usize) -> Vec<usize> {
        let n = distances.len();
        let mut medoids: Vec<usize> = Vec::with_capacity(k);
        while medoids.len() < k {
            let mut best: Option<(usize, f64)> = None;
            for candidate in 0..n {
                if medoids.contains(&candidate) {
                    continue;
                }
                let mut trial = medoids.clone();
                trial.push(candidate);
                let cost = Self::total_cost(distances, &trial);
                if best.is_none_or(|(_, b)| cost < b - 1e-12) {
                    best = Some((candidate, cost));
                }
            }
            match best {
                Some((candidate, _)) => medoids.push(candidate),
                None => break,
            }
        }
        let mut cost = Self::total_cost(distances, &medoids);
        loop {
            let mut best: Option<(usize, usize, f64)> = None;
            for slot in 0..medoids.len() {
                for candidate in 0..n {
                    if medoids.contains(&candidate) {
                        continue;
                    }
                    let mut trial = medoids.clone();
                    trial[slot] = candidate;
                    let trial_cost = Self::total_cost(distances, &trial);
                    if trial_cost < cost - 1e-12
                        && best.is_none_or(|(_, _, b)| trial_cost < b - 1e-12)
                    {
                        best = Some((slot, candidate, trial_cost));
                    }
                }
            }
            match best {
                Some((slot, candidate, trial_cost)) => {
                    medoids[slot] = candidate;
                    cost = trial_cost;
                }
                None => break,
            }
        }
        medoids
    }

    /// Whether two statutes are similar: `1 - distance` reaches the
    /// threshold ([`StatuteClusterer::with_threshold`]). Not used by
    /// [`StatuteClusterer::cluster`], which takes the number of clusters
    /// instead of a threshold.
    pub fn are_similar(&self, s1: &Statute, s2: &Statute) -> bool {
        let range = s1.preconditions.len().abs_diff(s2.preconditions.len());
        1.0 - Self::distance(s1, s2, range) >= self.similarity_threshold
    }

    /// Generate a description for a cluster
    fn describe_cluster(&self, statutes: &[Statute]) -> String {
        if statutes.is_empty() {
            return "Empty cluster".to_string();
        }

        // The first statute is the medoid.
        let medoid = &statutes[0];
        let avg_conditions = statutes
            .iter()
            .map(|s| s.preconditions.len())
            .sum::<usize>() as f64
            / statutes.len() as f64;

        format!(
            "Cluster of {} statutes around medoid {} ({}): {:?} effect, avg {:.1} conditions",
            statutes.len(),
            medoid.id,
            medoid.title,
            medoid.effect.effect_type,
            avg_conditions
        )
    }
}

impl Default for StatuteClusterer {
    fn default() -> Self {
        Self::new()
    }
}

/// A cluster of similar statutes
#[derive(Debug, Clone)]
pub struct StatuteCluster {
    /// Cluster ID
    pub id: usize,

    /// Statutes in this cluster
    pub statutes: Vec<Statute>,

    /// Description of cluster centroid
    pub centroid_description: String,
}

impl StatuteCluster {
    /// Get cluster size
    pub fn size(&self) -> usize {
        self.statutes.len()
    }

    /// Check if cluster is empty
    pub fn is_empty(&self) -> bool {
        self.statutes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ComparisonOp, Effect};

    #[test]
    fn test_inductive_learner() {
        let learner = InductiveLearner::new();
        let positive = vec![
            Statute::new("S1", "Test", Effect::grant("benefit"))
                .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
        ];
        let rule = learner.learn_from_examples(&positive, &[]);
        assert!(rule.is_some());
        let rule = rule.unwrap();
        assert!(rule.coverage > 0.0);
    }

    #[test]
    fn test_case_based_reasoner() {
        let reasoner = CaseBasedReasoner::new();
        let case1 = Case::new(
            "C1",
            "Test v. State",
            2020,
            crate::case_law::Court::Supreme,
            "US",
        )
        .with_facts("Test facts");
        let similar = reasoner.find_similar_cases(&case1, std::slice::from_ref(&case1), 1);
        assert_eq!(similar.len(), 1);
    }

    #[test]
    fn test_anomaly_detector() {
        let detector = AnomalyDetector::new();
        let statutes = vec![
            Statute::new("S1", "Normal", Effect::grant("benefit"))
                .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
        ];
        let anomalies = detector.detect_anomalies(&statutes);
        // Single statute shouldn't be flagged as anomaly
        assert_eq!(anomalies.len(), 0);
    }

    #[test]
    fn test_statute_clusterer() {
        let clusterer = StatuteClusterer::new();
        let statutes = vec![
            Statute::new("S1", "Test 1", Effect::grant("benefit")),
            Statute::new("S2", "Test 2", Effect::grant("benefit")),
        ];
        let clusters = clusterer.cluster(&statutes, 1);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].size(), 2);
    }

    #[test]
    fn test_learned_rule_quality() {
        let rule = LearnedRule {
            conditions: vec![],
            coverage: 0.8,
            confidence: 0.9,
            positive_count: 10,
            negative_count: 2,
        };
        assert!(rule.is_high_quality());
        assert!(rule.quality_score() > 0.8);
    }

    // ---- FOIL, PAM, contradictions ------------------------------------

    fn st(id: &str, effect: Effect, juris: &str, conds: &[Condition]) -> Statute {
        let mut s = Statute::new(id, id, effect).with_jurisdiction(juris);
        for c in conds {
            s = s.with_precondition(c.clone());
        }
        s
    }

    fn cond_a() -> Condition {
        Condition::age(ComparisonOp::GreaterOrEqual, 65)
    }
    fn cond_b() -> Condition {
        Condition::age(ComparisonOp::GreaterOrEqual, 18)
    }
    fn cond_i() -> Condition {
        Condition::income(ComparisonOp::LessThan, 20_000)
    }

    #[test]
    fn foil_gain_matches_the_definition() {
        // Computed with python3: 3*(log2(3/4) - log2(3/5)) and
        // 2*(log2(2/2) - log2(3/5)).
        let g1 = InductiveLearner::foil_gain(3, 2, 3, 1, 3);
        assert!(g1.is_some_and(|g| (g - 0.965_784_284_662_087_2).abs() < 1e-12));
        let g2 = InductiveLearner::foil_gain(3, 2, 2, 0, 2);
        assert!(g2.is_some_and(|g| (g - 1.473_931_188_332_412_4).abs() < 1e-12));
        assert_eq!(InductiveLearner::foil_gain(3, 2, 0, 1, 0), None);
    }

    fn foil_data() -> (Vec<Statute>, Vec<Statute>) {
        let e = || Effect::grant("x");
        let positive = vec![
            st("P1", e(), "US", &[cond_a(), cond_b()]),
            st("P2", e(), "US", &[cond_a(), cond_i()]),
            st("P3", e(), "US", &[cond_a(), cond_b()]),
        ];
        let negative = vec![
            st("N1", e(), "US", &[cond_a()]),
            st("N2", e(), "US", &[cond_i()]),
        ];
        (positive, negative)
    }

    #[test]
    fn foil_uses_the_negatives_to_choose_the_literal() {
        // With 0.6 coverage allowed, B (gain 1.47, no negative covered)
        // beats A (gain 0.97); 0.1.6 returned the first example's whole
        // condition list [A, B] regardless of the negatives.
        let (pos, neg) = foil_data();
        let learner = InductiveLearner::new().with_min_coverage(0.6);
        let rule = learner.learn_from_examples(&pos, &neg);
        assert!(rule.is_some());
        let rule = rule.expect("rule");
        // B first (no negative left), then A, which keeps the same two
        // positives, makes the rule most specific.
        assert_eq!(rule.conditions, vec![cond_b(), cond_a()]);
        assert!((rule.coverage - 2.0 / 3.0).abs() < 1e-12);
        assert!((rule.confidence - 1.0).abs() < 1e-12);
        assert_eq!((rule.positive_count, rule.negative_count), (3, 2));
    }

    #[test]
    fn foil_respects_the_coverage_requirement() {
        // At 0.7 coverage B (2 of 3) is inadmissible: A is chosen, and no
        // second literal keeps 3 positives, so the rule still covers one
        // negative.
        let (pos, neg) = foil_data();
        let rule = InductiveLearner::new().learn_from_examples(&pos, &neg);
        let rule = rule.expect("rule");
        assert_eq!(rule.conditions, vec![cond_a()]);
        assert!((rule.coverage - 1.0).abs() < 1e-12);
        assert!((rule.confidence - 0.75).abs() < 1e-12);
    }

    #[test]
    fn foil_returns_none_when_nothing_qualifies() {
        let e = || Effect::grant("x");
        // No literal is shared by 70 % of the positives.
        let pos = vec![
            st("P1", e(), "US", &[cond_a()]),
            st("P2", e(), "US", &[cond_b()]),
            st("P3", e(), "US", &[cond_i()]),
        ];
        assert!(
            InductiveLearner::new()
                .learn_from_examples(&pos, &[])
                .is_none()
        );
        // Positives without conditions.
        let bare = vec![st("P", e(), "US", &[])];
        assert!(
            InductiveLearner::new()
                .learn_from_examples(&bare, &[])
                .is_none()
        );
        // Zero complexity budget.
        let (p, n) = foil_data();
        assert!(
            InductiveLearner::new()
                .with_max_complexity(0)
                .learn_from_examples(&p, &n)
                .is_none()
        );
    }

    #[test]
    fn foil_without_negatives_describes_the_common_core() {
        let e = || Effect::grant("x");
        let pos = vec![
            st("P1", e(), "US", &[cond_a(), cond_b()]),
            st("P2", e(), "US", &[cond_a(), cond_b(), cond_i()]),
        ];
        let rule = InductiveLearner::new()
            .learn_from_examples(&pos, &[])
            .expect("rule");
        // The most specific conjunction both examples satisfy.
        assert_eq!(rule.conditions, vec![cond_a(), cond_b()]);
        assert!((rule.coverage - 1.0).abs() < 1e-12);
        let limited = InductiveLearner::new()
            .with_max_complexity(1)
            .learn_from_examples(&pos, &[])
            .expect("rule");
        assert_eq!(limited.conditions.len(), 1);
    }

    fn pam_data() -> Vec<Statute> {
        let g = || Effect::grant("x");
        let r = || Effect::revoke("x");
        vec![
            st("S1", g(), "JP", &[cond_a(), cond_b()]),
            st("S2", g(), "JP", &[cond_a()]),
            st("S3", g(), "JP", &[cond_a(), cond_b(), cond_i()]),
            st("S4", r(), "US", &[cond_b()]),
            st("S5", r(), "US", &[cond_b(), cond_i()]),
            st("S6", r(), "US", &[]),
        ]
    }

    #[test]
    fn gower_distances_match_independent_values() {
        // python3: d(S1,S2) = (0 + 0 + 0.5 + 0.5) / 4 = 0.25 ... see the
        // full matrix computed there, e.g. row S1 below.
        let s = pam_data();
        let row: Vec<f64> = s
            .iter()
            .map(|b| StatuteClusterer::distance(&s[0], b, 3))
            .collect();
        // Range of condition counts is 3 - 0 = 3.
        let expected = [
            0.0,
            0.208_333_333,
            0.166_666_667,
            0.708_333_333,
            0.666_666_667,
            0.916_666_667,
        ];
        for (got, want) in row.iter().zip(expected) {
            assert!((got - want).abs() < 1e-8, "{row:?}");
        }
    }

    #[test]
    fn pam_finds_the_optimal_medoids() {
        // Exhaustive search over all pairs (python3): the best medoids are
        // S1 and S4 with total cost 0.916666...
        let s = pam_data();
        let clusters = StatuteClusterer::new().cluster(&s, 2);
        assert_eq!(clusters.len(), 2);
        let ids: Vec<Vec<&str>> = clusters
            .iter()
            .map(|c| c.statutes.iter().map(|s| s.id.as_str()).collect())
            .collect();
        assert_eq!(ids[0], vec!["S1", "S2", "S3"]);
        assert_eq!(ids[1], vec!["S4", "S5", "S6"]);
        assert!(clusters[0].centroid_description.contains("medoid S1"));
        assert_eq!((clusters[0].id, clusters[1].id), (0, 1));
    }

    #[test]
    fn every_statute_is_assigned_exactly_once() {
        let s = pam_data();
        for k in 1..=8 {
            let clusters = StatuteClusterer::new().cluster(&s, k);
            assert_eq!(clusters.len(), k.min(6));
            let mut seen: Vec<&str> = clusters
                .iter()
                .flat_map(|c| c.statutes.iter().map(|s| s.id.as_str()))
                .collect();
            seen.sort_unstable();
            assert_eq!(seen, vec!["S1", "S2", "S3", "S4", "S5", "S6"], "k = {k}");
            assert!(clusters.iter().all(|c| !c.is_empty()));
        }
        assert!(StatuteClusterer::new().cluster(&s, 0).is_empty());
        assert!(StatuteClusterer::new().cluster(&[], 3).is_empty());
    }

    #[test]
    fn clustering_is_deterministic_and_swap_improves_on_build() {
        let s = pam_data();
        let a = StatuteClusterer::new().cluster(&s, 3);
        let b = StatuteClusterer::new().cluster(&s, 3);
        let ids = |c: &[StatuteCluster]| -> Vec<Vec<String>> {
            c.iter()
                .map(|c| c.statutes.iter().map(|s| s.id.clone()).collect())
                .collect()
        };
        assert_eq!(ids(&a), ids(&b));
        // k = 3 optimum (python3): medoids S1, S4, S6.
        let medoids: Vec<&str> = a.iter().map(|c| c.statutes[0].id.as_str()).collect();
        assert_eq!(medoids, vec!["S1", "S4", "S6"]);
    }

    #[test]
    fn old_clusterer_dropped_statutes() {
        // 0.1.6 with k = 1: statutes outside the first group vanished.
        let s = pam_data();
        let clusters = StatuteClusterer::new().cluster(&s, 1);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].size(), 6);
    }

    fn contradictory(conds: &[Condition]) -> bool {
        let statute = st("X", Effect::grant("x"), "US", conds);
        AnomalyDetector::new().try_has_contradictory_conditions(&statute) == Ok(true)
    }

    #[test]
    fn contradictions_are_found_for_every_operator() {
        use ComparisonOp::*;
        // The one case 0.1.6 knew.
        assert!(contradictory(&[
            Condition::age(GreaterOrEqual, 65),
            Condition::age(LessThan, 60)
        ]));
        // Cases it missed.
        assert!(contradictory(&[
            Condition::age(GreaterThan, 30),
            Condition::age(LessOrEqual, 20)
        ]));
        assert!(contradictory(&[
            Condition::age(Equal, 18),
            Condition::age(Equal, 21)
        ]));
        assert!(contradictory(&[
            Condition::age(GreaterOrEqual, 18),
            Condition::age(LessThan, 18)
        ]));
        assert!(contradictory(&[
            Condition::income(GreaterThan, 100),
            Condition::income(LessThan, 50)
        ]));
        assert!(contradictory(&[
            Condition::age(Equal, 30),
            Condition::age(NotEqual, 30)
        ]));
        // Satisfiable combinations are not flagged (and the old check did
        // not flag them either).
        assert!(!contradictory(&[
            Condition::age(GreaterOrEqual, 18),
            Condition::age(LessThan, 65)
        ]));
        assert!(!contradictory(&[
            Condition::age(GreaterOrEqual, 18),
            Condition::age(LessOrEqual, 18)
        ]));
        assert!(!contradictory(&[
            Condition::age(GreaterThan, 17),
            Condition::age(LessThan, 19)
        ]));
        assert!(!contradictory(&[cond_a(), cond_i()]));
        assert!(!contradictory(&[]));
    }

    #[test]
    fn contradictions_inside_compound_conditions() {
        use ComparisonOp::*;
        let both = Condition::And(
            Box::new(Condition::age(GreaterOrEqual, 65)),
            Box::new(Condition::age(LessThan, 60)),
        );
        assert!(contradictory(&[both]));
        let not_self = Condition::Not(Box::new(Condition::age(GreaterOrEqual, 18)));
        assert!(contradictory(&[
            Condition::age(GreaterOrEqual, 18),
            not_self
        ]));
        // An unsupported condition does not hide a contradiction between
        // the others, nor create one.
        let pattern = Condition::Pattern {
            attribute: "name".into(),
            pattern: "^A".into(),
            negated: false,
        };
        assert!(contradictory(&[
            pattern.clone(),
            Condition::age(Equal, 18),
            Condition::age(Equal, 21)
        ]));
        assert!(!contradictory(&[pattern, Condition::age(Equal, 18)]));
    }

    #[test]
    fn detect_anomalies_reports_the_contradiction() {
        let bad = st(
            "BAD",
            Effect::grant("x"),
            "US",
            &[
                Condition::age(ComparisonOp::GreaterThan, 30),
                Condition::age(ComparisonOp::LessOrEqual, 20),
            ],
        );
        let ok = st("OK", Effect::grant("x"), "US", &[cond_b()]);
        let anomalies = AnomalyDetector::new().detect_anomalies(&[bad, ok]);
        assert_eq!(anomalies.len(), 1);
        assert_eq!(anomalies[0].statute_id, "BAD");
        assert!(
            anomalies[0]
                .reasons
                .iter()
                .any(|r| r.contains("contradict"))
        );
    }
}
