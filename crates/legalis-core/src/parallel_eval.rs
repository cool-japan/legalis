//! Parallel batch evaluation with work stealing.
//!
//! This module provides parallel evaluation of statutes and conditions
//! using work stealing for optimal load balancing across CPU cores.
//!
//! Evaluation needs the facts of a case: use the context-taking methods
//! [`ParallelEvaluator::evaluate_batch_with`],
//! [`ParallelEvaluator::partition_by_satisfaction_with`],
//! [`ParallelEvaluator::compute_stats_with`] and
//! [`ConditionEvaluator::evaluate_all_with`]. Each condition is evaluated
//! with [`Condition::evaluate`] (the sequential engine, so results equal
//! sequential evaluation exactly, errors included), statutes and
//! conditions being distributed over rayon's work-stealing pool when the
//! `parallel` feature is on and evaluated in order otherwise. Results are
//! always in input order. An evaluation error is reported per statute or
//! per condition; it is never counted as satisfied.
//!
//! The context-free methods of 0.1.6 (`evaluate_batch`,
//! `partition_by_satisfaction`, `compute_stats`, `evaluate_all`) are
//! deprecated: they evaluate against an empty context, so only conditions
//! that need no facts can be satisfied.
//!
//! ## Features
//!
//! - **Work stealing**: Automatic load balancing using rayon
//! - **Batch processing**: Evaluate multiple statutes in parallel
//! - **Chunked evaluation**: Process large collections efficiently
//! - **Result aggregation**: Collect results with minimal overhead
//!
//! ## When to Use
//!
//! Parallel evaluation is beneficial when:
//!
//! - Processing hundreds or thousands of statutes
//! - Evaluation involves complex conditions
//! - Multi-core CPU is available
//! - Latency is more important than throughput
//!
//! ## Example
//!
//! ```
//! use legalis_core::parallel_eval::ParallelEvaluator;
//! use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
//! use std::collections::HashMap;
//!
//! // Create statutes
//! let statutes = vec![
//!     Statute::new("s1", "Statute 1", Effect::new(EffectType::Grant, "Benefit"))
//!         .with_precondition(Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 }),
//!     Statute::new("s2", "Statute 2", Effect::new(EffectType::Revoke, "Penalty"))
//!         .with_precondition(Condition::Income { operator: ComparisonOp::LessThan, value: 50000 }),
//! ];
//!
//! let mut facts = HashMap::new();
//! facts.insert("age".to_string(), "30".to_string());
//! facts.insert("income".to_string(), "80000".to_string());
//! let ctx = legalis_core::AttributeBasedContext::new(facts);
//!
//! let evaluator = ParallelEvaluator::new();
//! let results = evaluator.evaluate_batch_with(&statutes, &ctx);
//! assert_eq!(results[0].result, Ok(true));  // age 30 >= 18
//! assert_eq!(results[1].result, Ok(false)); // income 80000 is not < 50000
//! ```

#[cfg(feature = "parallel")]
use rayon::prelude::*;

use crate::{Condition, EvaluationContext, EvaluationError, Statute};
use std::collections::HashMap;

/// The outcome of evaluating one statute's preconditions in a context.
#[derive(Clone, Debug, PartialEq)]
pub struct StatuteOutcome {
    /// Statute ID
    pub statute_id: String,
    /// `Ok(true)` when every precondition holds (vacuously for a statute
    /// without preconditions), `Ok(false)` when one is false, or the first
    /// error, evaluating the preconditions in order and stopping at the
    /// first that is not true. Exceptions of the statute are not
    /// considered.
    pub result: Result<bool, EvaluationError>,
    /// Evaluation duration in microseconds
    pub duration_us: u64,
}

/// Statute IDs grouped by outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SatisfactionPartition {
    /// Statutes whose preconditions all hold.
    pub satisfied: Vec<String>,
    /// Statutes with a false precondition.
    pub unsatisfied: Vec<String>,
    /// Statutes that could not be evaluated, with the error.
    pub undetermined: Vec<(String, EvaluationError)>,
}

/// Counts over a batch of [`StatuteOutcome`]s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutcomeStats {
    /// Statutes evaluated.
    pub total_count: usize,
    /// Satisfied statutes.
    pub satisfied_count: usize,
    /// Statutes with a false precondition.
    pub unsatisfied_count: usize,
    /// Statutes whose evaluation failed.
    pub undetermined_count: usize,
    /// Total evaluation time in microseconds.
    pub total_duration_us: u64,
    /// Average evaluation time per statute in microseconds.
    pub avg_duration_us: u64,
}

fn evaluate_statute<C: EvaluationContext>(statute: &Statute, context: &C) -> StatuteOutcome {
    let start = std::time::Instant::now();
    let mut result = Ok(true);
    for condition in &statute.preconditions {
        match condition.evaluate(context) {
            Ok(true) => {}
            other => {
                result = other;
                break;
            }
        }
    }
    StatuteOutcome {
        statute_id: statute.id.clone(),
        result,
        duration_us: u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX),
    }
}

/// The context of the deprecated context-free methods: no facts at all.
fn empty_context() -> crate::AttributeBasedContext {
    crate::AttributeBasedContext::new(HashMap::new())
}

/// Result of evaluating a statute.
#[derive(Clone, Debug)]
pub struct EvaluationResult {
    /// Statute ID
    pub statute_id: String,
    /// Whether all preconditions are satisfied
    pub satisfied: bool,
    /// Evaluation duration in microseconds
    pub duration_us: u64,
}

/// Parallel evaluator for batch statute processing.
pub struct ParallelEvaluator {
    /// Minimum statutes per work unit
    chunk_size: usize,
}

impl ParallelEvaluator {
    /// Creates a new parallel evaluator with default settings.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::parallel_eval::ParallelEvaluator;
    ///
    /// let evaluator = ParallelEvaluator::new();
    /// ```
    pub fn new() -> Self {
        Self { chunk_size: 100 }
    }

    /// Creates a parallel evaluator with custom chunk size.
    ///
    /// The chunk size determines how many statutes are processed
    /// in each work unit. Larger chunks reduce overhead but may
    /// lead to load imbalance.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::parallel_eval::ParallelEvaluator;
    ///
    /// let evaluator = ParallelEvaluator::with_chunk_size(50);
    /// ```
    pub fn with_chunk_size(chunk_size: usize) -> Self {
        Self { chunk_size }
    }

    /// The minimum number of statutes per parallel work unit (used with
    /// the `parallel` feature).
    #[must_use]
    pub fn chunk_size(&self) -> usize {
        self.chunk_size
    }

    /// Evaluates the preconditions of every statute in `context`, in
    /// parallel with the `parallel` feature. Results are in input order.
    ///
    /// With the `parallel` feature each work unit holds at least
    /// `chunk_size` statutes (a chunk size of 0 counts as 1).
    #[cfg(feature = "parallel")]
    pub fn evaluate_batch_with<C: EvaluationContext + Sync>(
        &self,
        statutes: &[Statute],
        context: &C,
    ) -> Vec<StatuteOutcome> {
        statutes
            .par_iter()
            .with_min_len(self.chunk_size.max(1))
            .map(|statute| evaluate_statute(statute, context))
            .collect()
    }

    /// Evaluates the preconditions of every statute in `context`
    /// sequentially (the `parallel` feature is off). Results are in input
    /// order.
    #[cfg(not(feature = "parallel"))]
    pub fn evaluate_batch_with<C: EvaluationContext + Sync>(
        &self,
        statutes: &[Statute],
        context: &C,
    ) -> Vec<StatuteOutcome> {
        statutes
            .iter()
            .map(|statute| evaluate_statute(statute, context))
            .collect()
    }

    /// Groups statute IDs by their outcome in `context`.
    pub fn partition_by_satisfaction_with<C: EvaluationContext + Sync>(
        &self,
        statutes: &[Statute],
        context: &C,
    ) -> SatisfactionPartition {
        let mut partition = SatisfactionPartition::default();
        for outcome in self.evaluate_batch_with(statutes, context) {
            match outcome.result {
                Ok(true) => partition.satisfied.push(outcome.statute_id),
                Ok(false) => partition.unsatisfied.push(outcome.statute_id),
                Err(e) => partition.undetermined.push((outcome.statute_id, e)),
            }
        }
        partition
    }

    /// Counts the outcomes of a batch in `context`.
    pub fn compute_stats_with<C: EvaluationContext + Sync>(
        &self,
        statutes: &[Statute],
        context: &C,
    ) -> OutcomeStats {
        let outcomes = self.evaluate_batch_with(statutes, context);
        let total_count = outcomes.len();
        let satisfied_count = outcomes.iter().filter(|o| o.result == Ok(true)).count();
        let unsatisfied_count = outcomes.iter().filter(|o| o.result == Ok(false)).count();
        let total_duration_us = outcomes
            .iter()
            .fold(0u64, |acc, o| acc.saturating_add(o.duration_us));
        OutcomeStats {
            total_count,
            satisfied_count,
            unsatisfied_count,
            undetermined_count: total_count - satisfied_count - unsatisfied_count,
            total_duration_us,
            avg_duration_us: if total_count > 0 {
                total_duration_us / total_count as u64
            } else {
                0
            },
        }
    }

    /// Evaluates a batch of statutes against an **empty** context (no
    /// facts). A statute is `satisfied` only when all its preconditions
    /// hold without any fact (for example a statute without
    /// preconditions); a precondition that needs a fact is not satisfied.
    /// Results are in input order.
    ///
    /// # Example
    ///
    /// ```
    /// # #![allow(deprecated)]
    /// use legalis_core::parallel_eval::ParallelEvaluator;
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    ///
    /// let statutes = vec![
    ///     Statute::new("s1", "Statute 1", Effect::new(EffectType::Grant, "Benefit")),
    ///     Statute::new("s2", "Statute 2", Effect::new(EffectType::Revoke, "Penalty"))
    ///         .with_precondition(Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 }),
    /// ];
    ///
    /// let evaluator = ParallelEvaluator::new();
    /// let results = evaluator.evaluate_batch(&statutes);
    /// assert!(results[0].satisfied);
    /// assert!(!results[1].satisfied); // no age is known
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "evaluates without facts; use evaluate_batch_with(statutes, context)"
    )]
    pub fn evaluate_batch(&self, statutes: &[Statute]) -> Vec<EvaluationResult> {
        self.evaluate_batch_with(statutes, &empty_context())
            .into_iter()
            .map(|o| EvaluationResult {
                statute_id: o.statute_id,
                satisfied: o.result == Ok(true),
                duration_us: o.duration_us,
            })
            .collect()
    }

    /// Evaluates statutes against an empty context (see the deprecated
    /// `evaluate_batch`) and groups results by satisfaction status.
    ///
    /// Returns a tuple of (satisfied, not satisfied) statute IDs; "not
    /// satisfied" includes statutes that need facts.
    ///
    /// # Example
    ///
    /// ```
    /// # #![allow(deprecated)]
    /// use legalis_core::parallel_eval::ParallelEvaluator;
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    ///
    /// let statutes = vec![
    ///     Statute::new("s1", "Statute 1", Effect::new(EffectType::Grant, "Benefit")),
    ///     Statute::new("s2", "Statute 2", Effect::new(EffectType::Revoke, "Penalty"))
    ///         .with_precondition(Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 }),
    /// ];
    ///
    /// let evaluator = ParallelEvaluator::new();
    /// let (satisfied, unsatisfied) = evaluator.partition_by_satisfaction(&statutes);
    /// assert_eq!(satisfied, vec!["s1".to_string()]);
    /// assert_eq!(unsatisfied, vec!["s2".to_string()]);
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "evaluates without facts; use partition_by_satisfaction_with(statutes, context)"
    )]
    #[allow(deprecated)]
    pub fn partition_by_satisfaction(&self, statutes: &[Statute]) -> (Vec<String>, Vec<String>) {
        let results = self.evaluate_batch(statutes);
        let mut satisfied = Vec::new();
        let mut unsatisfied = Vec::new();

        for result in results {
            if result.satisfied {
                satisfied.push(result.statute_id);
            } else {
                unsatisfied.push(result.statute_id);
            }
        }

        (satisfied, unsatisfied)
    }

    /// Computes statistics for batch evaluation against an empty context
    /// (see the deprecated `evaluate_batch`).
    ///
    /// # Example
    ///
    /// ```
    /// # #![allow(deprecated)]
    /// use legalis_core::parallel_eval::ParallelEvaluator;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let statutes = vec![
    ///     Statute::new("s1", "Statute 1", Effect::new(EffectType::Grant, "Benefit")),
    ///     Statute::new("s2", "Statute 2", Effect::new(EffectType::Revoke, "Penalty")),
    /// ];
    ///
    /// let evaluator = ParallelEvaluator::new();
    /// let stats = evaluator.compute_stats(&statutes);
    /// assert_eq!(stats.satisfied_count, 2); // no preconditions
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "evaluates without facts; use compute_stats_with(statutes, context)"
    )]
    #[allow(deprecated)]
    pub fn compute_stats(&self, statutes: &[Statute]) -> EvaluationStats {
        let results = self.evaluate_batch(statutes);
        let total_count = results.len();
        let satisfied_count = results.iter().filter(|r| r.satisfied).count();
        let total_duration_us = results.iter().map(|r| r.duration_us).sum();
        let avg_duration_us = if total_count > 0 {
            total_duration_us / total_count as u64
        } else {
            0
        };

        EvaluationStats {
            total_count,
            satisfied_count,
            unsatisfied_count: total_count - satisfied_count,
            total_duration_us,
            avg_duration_us,
        }
    }
}

impl Default for ParallelEvaluator {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics from batch evaluation.
#[derive(Clone, Debug)]
pub struct EvaluationStats {
    /// Total number of statutes evaluated
    pub total_count: usize,
    /// Number of satisfied statutes
    pub satisfied_count: usize,
    /// Number of unsatisfied statutes
    pub unsatisfied_count: usize,
    /// Total evaluation time in microseconds
    pub total_duration_us: u64,
    /// Average evaluation time per statute in microseconds
    pub avg_duration_us: u64,
}

impl EvaluationStats {
    /// Returns the satisfaction rate (0.0 to 1.0).
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::parallel_eval::EvaluationStats;
    ///
    /// let stats = EvaluationStats {
    ///     total_count: 100,
    ///     satisfied_count: 75,
    ///     unsatisfied_count: 25,
    ///     total_duration_us: 1000,
    ///     avg_duration_us: 10,
    /// };
    ///
    /// assert_eq!(stats.satisfaction_rate(), 0.75);
    /// ```
    pub fn satisfaction_rate(&self) -> f64 {
        if self.total_count == 0 {
            0.0
        } else {
            self.satisfied_count as f64 / self.total_count as f64
        }
    }

    /// Returns the throughput in statutes per second.
    pub fn throughput(&self) -> f64 {
        if self.total_duration_us == 0 {
            0.0
        } else {
            self.total_count as f64 / (self.total_duration_us as f64 / 1_000_000.0)
        }
    }
}

/// Work-stealing condition evaluator.
///
/// Evaluates multiple conditions in parallel with automatic load balancing.
pub struct ConditionEvaluator {
    /// Minimum conditions per work unit
    chunk_size: usize,
}

impl ConditionEvaluator {
    /// Creates a new condition evaluator.
    pub fn new() -> Self {
        Self { chunk_size: 50 }
    }

    /// Creates a condition evaluator with custom chunk size.
    pub fn with_chunk_size(chunk_size: usize) -> Self {
        Self { chunk_size }
    }

    /// The minimum number of conditions per parallel work unit (used with
    /// the `parallel` feature).
    #[must_use]
    pub fn chunk_size(&self) -> usize {
        self.chunk_size
    }

    /// Evaluates every condition in `context` with [`Condition::evaluate`]
    /// (in parallel with the `parallel` feature). Results are in input
    /// order and equal sequential evaluation, errors included.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::parallel_eval::ConditionEvaluator;
    /// use legalis_core::{AttributeBasedContext, Condition, ComparisonOp};
    /// use std::collections::HashMap;
    ///
    /// let conditions = vec![
    ///     Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 },
    ///     Condition::Income { operator: ComparisonOp::LessThan, value: 50000 },
    /// ];
    /// let mut facts = HashMap::new();
    /// facts.insert("age".to_string(), "16".to_string());
    /// let ctx = AttributeBasedContext::new(facts);
    ///
    /// let results = ConditionEvaluator::new().evaluate_all_with(&conditions, &ctx);
    /// assert_eq!(results[0], Ok(false));
    /// assert!(results[1].is_err()); // income unknown
    /// ```
    #[cfg(feature = "parallel")]
    pub fn evaluate_all_with<C: EvaluationContext + Sync>(
        &self,
        conditions: &[Condition],
        context: &C,
    ) -> Vec<Result<bool, EvaluationError>> {
        conditions
            .par_iter()
            .with_min_len(self.chunk_size.max(1))
            .map(|c| c.evaluate(context))
            .collect()
    }

    /// Evaluates every condition in `context` sequentially (the `parallel`
    /// feature is off). Results are in input order.
    #[cfg(not(feature = "parallel"))]
    pub fn evaluate_all_with<C: EvaluationContext + Sync>(
        &self,
        conditions: &[Condition],
        context: &C,
    ) -> Vec<Result<bool, EvaluationError>> {
        conditions.iter().map(|c| c.evaluate(context)).collect()
    }

    /// Evaluates every condition against an **empty** context: `true` only
    /// for conditions that hold without any fact; a condition that needs a
    /// fact (or fails to evaluate) gives `false`. Input order.
    #[deprecated(
        since = "0.1.7",
        note = "evaluates without facts; use evaluate_all_with(conditions, context)"
    )]
    pub fn evaluate_all(&self, conditions: &[Condition]) -> Vec<bool> {
        self.evaluate_all_with(conditions, &empty_context())
            .into_iter()
            .map(|r| r == Ok(true))
            .collect()
    }
}

impl Default for ConditionEvaluator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType};

    fn ctx(pairs: &[(&str, &str)]) -> AttributeBasedContext {
        AttributeBasedContext::new(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        )
    }

    fn adult() -> Condition {
        Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        }
    }

    fn sample_statutes() -> Vec<Statute> {
        vec![
            Statute::new(
                "free",
                "No preconditions",
                Effect::new(EffectType::Grant, "g"),
            ),
            Statute::new("adult", "Adults", Effect::new(EffectType::Grant, "g"))
                .with_precondition(adult()),
            Statute::new(
                "poor-adult",
                "Low income adults",
                Effect::new(EffectType::Grant, "g"),
            )
            .with_precondition(adult())
            .with_precondition(Condition::Income {
                operator: ComparisonOp::LessThan,
                value: 50_000,
            }),
            Statute::new(
                "custom",
                "Needs judgement",
                Effect::new(EffectType::Grant, "g"),
            )
            .with_precondition(Condition::custom("good faith")),
        ]
    }

    #[test]
    fn test_evaluator_new() {
        let evaluator = ParallelEvaluator::new();
        assert_eq!(evaluator.chunk_size, 100);
    }

    #[test]
    fn age_16_does_not_satisfy_an_adult_statute() {
        let statutes = sample_statutes();
        let teen = ctx(&[("age", "16"), ("income", "10000")]);
        let out = ParallelEvaluator::new().evaluate_batch_with(&statutes, &teen);
        let ids: Vec<&str> = out.iter().map(|o| o.statute_id.as_str()).collect();
        assert_eq!(ids, vec!["free", "adult", "poor-adult", "custom"]);
        assert_eq!(out[0].result, Ok(true));
        // The 0.1.6 evaluator reported every statute as satisfied.
        assert_eq!(out[1].result, Ok(false));
        assert_eq!(out[2].result, Ok(false));
        assert!(out[3].result.is_err());
    }

    #[test]
    fn batch_equals_sequential_evaluation() {
        let statutes: Vec<Statute> = (0..250)
            .map(|i| {
                Statute::new(format!("s{i}"), "t", Effect::new(EffectType::Grant, "g"))
                    .with_precondition(Condition::Age {
                        operator: ComparisonOp::GreaterOrEqual,
                        value: i % 40,
                    })
            })
            .collect();
        let c = ctx(&[("age", "21")]);
        let out = ParallelEvaluator::with_chunk_size(0).evaluate_batch_with(&statutes, &c);
        for (s, o) in statutes.iter().zip(&out) {
            assert_eq!(o.statute_id, s.id);
            assert_eq!(o.result, s.preconditions[0].evaluate(&c));
        }
        let stats = ParallelEvaluator::new().compute_stats_with(&statutes, &c);
        // value = i % 40 <= 21 for 22 of every 40 values: 6 full cycles of
        // 22 plus i in 240..250 (values 0..9, all <= 21).
        assert_eq!(stats.satisfied_count, 6 * 22 + 10);
        assert_eq!(stats.unsatisfied_count, 250 - (6 * 22 + 10));
        assert_eq!(stats.undetermined_count, 0);
    }

    #[test]
    fn partition_separates_undetermined() {
        let p = ParallelEvaluator::new()
            .partition_by_satisfaction_with(&sample_statutes(), &ctx(&[("age", "30")]));
        assert_eq!(p.satisfied, vec!["free".to_string(), "adult".to_string()]);
        assert!(p.unsatisfied.is_empty());
        let undetermined: Vec<&str> = p.undetermined.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(undetermined, vec!["poor-adult", "custom"]);
    }

    #[test]
    #[allow(deprecated)]
    fn context_free_methods_do_not_invent_satisfaction() {
        let statutes = sample_statutes();
        let evaluator = ParallelEvaluator::new();
        let results = evaluator.evaluate_batch(&statutes);
        let satisfied: Vec<bool> = results.iter().map(|r| r.satisfied).collect();
        assert_eq!(satisfied, vec![true, false, false, false]);
        let (yes, no) = evaluator.partition_by_satisfaction(&statutes);
        assert_eq!(yes, vec!["free".to_string()]);
        assert_eq!(no.len(), 3);
        let stats = evaluator.compute_stats(&statutes);
        assert_eq!(stats.total_count, 4);
        assert_eq!(stats.satisfied_count, 1);
    }

    #[test]
    fn test_satisfaction_rate() {
        let stats = EvaluationStats {
            total_count: 100,
            satisfied_count: 75,
            unsatisfied_count: 25,
            total_duration_us: 1000,
            avg_duration_us: 10,
        };

        assert_eq!(stats.satisfaction_rate(), 0.75);
    }

    #[test]
    fn conditions_match_sequential_evaluation() {
        let conditions = vec![
            adult(),
            Condition::Income {
                operator: ComparisonOp::LessThan,
                value: 50_000,
            },
            adult().not(),
            // And(error, false): the sequential engine reports the error.
            Condition::custom("x").and(Condition::Age {
                operator: ComparisonOp::LessThan,
                value: 5,
            }),
            Condition::has_attribute("age"),
        ];
        let c = ctx(&[("age", "30"), ("income", "90000")]);
        let out = ConditionEvaluator::with_chunk_size(1).evaluate_all_with(&conditions, &c);
        let expected: Vec<_> = conditions.iter().map(|x| x.evaluate(&c)).collect();
        assert_eq!(out, expected);
        // The 0.1.6 evaluator answered true for each.
        assert_eq!(out[1], Ok(false));
        assert_eq!(out[2], Ok(false));
        assert!(out[3].is_err());
    }

    #[test]
    #[allow(deprecated)]
    fn deprecated_evaluate_all_is_false_without_facts() {
        let conditions = vec![
            adult(),
            adult().or(adult().not()),
            Condition::has_attribute("x"),
        ];
        let out = ConditionEvaluator::new().evaluate_all(&conditions);
        assert_eq!(out, vec![false, false, false]);
    }
}
