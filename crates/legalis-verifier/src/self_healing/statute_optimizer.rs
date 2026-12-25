//! Statute optimization: redundancy, complexity and refactoring proposals.

use super::SelfHealingConfig;
use super::common::{applicability, condition_nodes, entails_opt};
use crate::checks::logic::{entails, jointly_satisfiable};
use crate::checks::walk::statute_roots;
use legalis_core::{Condition, MAX_CONDITION_DEPTH, Statute};
use serde::{Deserialize, Serialize};

/// Statute optimizer
pub struct StatuteOptimizer {
    pub(super) config: SelfHealingConfig,
}

impl StatuteOptimizer {
    /// Create a new statute optimizer
    pub fn new(config: SelfHealingConfig) -> Self {
        Self { config }
    }

    /// Optimize statutes for clarity and consistency
    pub fn optimize(&self, statutes: &[Statute]) -> Vec<OptimizationProposal> {
        let mut proposals = Vec::new();

        if !self.config.enable_statute_optimization {
            return proposals;
        }

        for statute in statutes {
            // Detect redundancy
            if let Some(proposal) = self.detect_redundancy(statute, statutes) {
                proposals.push(proposal);
            }

            // Check complexity
            if let Some(proposal) = self.analyze_complexity(statute) {
                proposals.push(proposal);
            }

            // Suggest refactoring
            if let Some(proposal) = self.suggest_refactoring(statute) {
                proposals.push(proposal);
            }
        }

        proposals
    }

    /// Detect redundancy: a statute that duplicates another.
    ///
    /// Two statutes are *equivalent* when their effects are equal (type and
    /// description) and the conditions under which they apply entail each
    /// other (decided exactly); merging them loses nothing and removes the
    /// statute's condition nodes, so `complexity_reduction` is the share of
    /// the pair's condition nodes that disappear, with confidence 1.0. Two
    /// statutes that are only *similar* (content similarity above 0.8, see
    /// [`similarity_score`](Self::similarity_score)) get a proposal to
    /// review them for a merge, with the similarity as confidence and a
    /// `complexity_reduction` of 0.0: nothing is shown to disappear.
    pub(super) fn detect_redundancy(
        &self,
        statute: &Statute,
        all_statutes: &[Statute],
    ) -> Option<OptimizationProposal> {
        for other in all_statutes {
            if statute.id == other.id {
                continue;
            }
            let similarity = self.similarity_score(statute, other);
            let equivalent = statute.effect.effect_type == other.effect.effect_type
                && statute.effect.description == other.effect.description
                && {
                    let (a, b) = (applicability(statute), applicability(other));
                    entails_opt(a.as_ref(), b.as_ref()).is_yes()
                        && entails_opt(b.as_ref(), a.as_ref()).is_yes()
                };
            if equivalent {
                let (mine, theirs) = (condition_nodes(statute), condition_nodes(other));
                let reduction = if mine + theirs == 0 {
                    0.0
                } else {
                    mine as f64 * 100.0 / (mine + theirs) as f64
                };
                return Some(OptimizationProposal {
                    id: uuid::Uuid::new_v4().to_string(),
                    statute_id: statute.id.clone(),
                    optimization_type: OptimizationType::RedundancyRemoval,
                    description: format!(
                        "Merge into statute {}: same effect, and the two apply in exactly the same contexts",
                        other.id
                    ),
                    complexity_reduction: reduction,
                    confidence: 1.0,
                });
            }
            if similarity > 0.8 {
                return Some(OptimizationProposal {
                    id: uuid::Uuid::new_v4().to_string(),
                    statute_id: statute.id.clone(),
                    optimization_type: OptimizationType::RedundancyRemoval,
                    description: format!(
                        "Review for a merge with similar statute {} (content similarity {similarity:.2})",
                        other.id
                    ),
                    complexity_reduction: 0.0,
                    confidence: similarity,
                });
            }
        }
        None
    }

    /// Content similarity of two statutes in `[0, 1]`: effect, preconditions
    /// and entity types, as defined by
    /// [`legalis_core::similarity::statute_similarity`].
    pub(super) fn similarity_score(&self, s1: &Statute, s2: &Statute) -> f64 {
        legalis_core::similarity::statute_similarity(s1, s2)
    }

    /// A proposal to simplify a statute whose measured complexity
    /// ([`calculate_complexity`](Self::calculate_complexity)) exceeds the
    /// configured threshold. It is made only when
    /// [`simplify`](Self::simplify) found an equivalent statute with fewer
    /// condition nodes; `complexity_reduction` is the share of the nodes that
    /// disappear and the confidence is 1.0, because the equivalence is
    /// decided.
    pub(super) fn analyze_complexity(&self, statute: &Statute) -> Option<OptimizationProposal> {
        if self.calculate_complexity(statute) <= self.config.complexity_threshold {
            return None;
        }
        let simpler = self.simplify(statute)?;
        let (before, after) = (condition_nodes(statute), condition_nodes(&simpler));
        let conditions: Vec<String> = simpler
            .preconditions
            .iter()
            .map(ToString::to_string)
            .collect();
        Some(OptimizationProposal {
            id: uuid::Uuid::new_v4().to_string(),
            statute_id: statute.id.clone(),
            optimization_type: OptimizationType::ComplexityReduction,
            description: format!(
                "Simplify the conditions from {before} to {after} nodes without changing when the statute applies; preconditions: {}; exceptions: {}",
                if conditions.is_empty() {
                    "none".to_string()
                } else {
                    conditions.join(" AND ")
                },
                simpler.exceptions.len()
            ),
            complexity_reduction: percent_removed(before, after),
            confidence: 1.0,
        })
    }

    /// The complexity of a statute's conditions in `[0, 1]`: the score of
    /// [`crate::analyze_complexity`] (number, nesting, connectives and kinds
    /// of conditions, discretion) over the preconditions and the exception
    /// conditions, divided by 100; 1 when a condition is nested deeper than
    /// [`MAX_CONDITION_DEPTH`]. The title and other texts play no role.
    pub(super) fn calculate_complexity(&self, statute: &Statute) -> f64 {
        if too_deep(statute) {
            return 1.0;
        }
        let mut measured = statute.clone();
        measured
            .preconditions
            .extend(statute.exceptions.iter().map(|e| e.condition.clone()));
        f64::from(crate::analyze_complexity(&measured).complexity_score) / 100.0
    }

    /// A proposal to split a statute whose measured complexity exceeds the
    /// configured threshold into the statutes of [`split`](Self::split).
    /// `complexity_reduction` compares the condition nodes of the largest
    /// part with those of the statute; the confidence is 1.0, because the
    /// parts together apply in exactly the same cases.
    pub(super) fn suggest_refactoring(&self, statute: &Statute) -> Option<OptimizationProposal> {
        if self.calculate_complexity(statute) <= self.config.complexity_threshold {
            return None;
        }
        let parts = self.split(statute)?;
        let before = condition_nodes(statute);
        let largest = parts.iter().map(condition_nodes).max()?;
        Some(OptimizationProposal {
            id: uuid::Uuid::new_v4().to_string(),
            statute_id: statute.id.clone(),
            optimization_type: OptimizationType::Refactoring,
            description: format!(
                "Split into {} statutes, one for each alternative of a precondition ({}); the largest has {largest} of the {before} condition nodes",
                parts.len(),
                parts
                    .iter()
                    .map(|p| p.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            complexity_reduction: percent_removed(before, largest),
            confidence: 1.0,
        })
    }

    /// An equivalent statute with fewer condition nodes, or `None` when none
    /// was found or its equivalence was not decided.
    ///
    /// Tried are: dropping a side of an `And` that the other side entails
    /// (of an `Or` that entails the other side), double negations, dropping
    /// preconditions entailed by the others, and dropping exceptions that
    /// never meet the preconditions. The result is returned only when the
    /// applicability of both statutes is shown to entail each other. Statutes
    /// with more than [`MAX_SIMPLIFIED_NODES`] condition nodes are not
    /// looked at.
    #[must_use]
    pub fn simplify(&self, statute: &Statute) -> Option<Statute> {
        if too_deep(statute) || condition_nodes(statute) > MAX_SIMPLIFIED_NODES {
            return None;
        }
        let mut simpler = statute.clone();
        for condition in &mut simpler.preconditions {
            *condition = simplify_condition(condition);
        }
        for exception in &mut simpler.exceptions {
            exception.condition = simplify_condition(&exception.condition);
        }
        let mut i = 0;
        while i < simpler.preconditions.len() {
            let mut rest = simpler.preconditions.clone();
            let candidate = rest.remove(i);
            if entails_opt(conjunction(&rest).as_ref(), Some(&candidate)).is_yes() {
                simpler.preconditions = rest;
            } else {
                i += 1;
            }
        }
        let preconditions = simpler.preconditions.clone();
        simpler.exceptions.retain(|e| {
            let mut all: Vec<&Condition> = preconditions.iter().collect();
            all.push(&e.condition);
            !jointly_satisfiable(&all).is_no()
        });
        let equivalent = {
            let (a, b) = (applicability(statute), applicability(&simpler));
            entails_opt(a.as_ref(), b.as_ref()).is_yes()
                && entails_opt(b.as_ref(), a.as_ref()).is_yes()
        };
        (equivalent && condition_nodes(&simpler) < condition_nodes(statute)).then_some(simpler)
    }

    /// The statutes, one for each alternative of the first precondition that
    /// is an `Or`, that together apply in exactly the cases of `statute`:
    /// each keeps everything else of it and gets the id `<id>-part-<n>`.
    /// `None` when no precondition is an `Or` or a condition is nested deeper
    /// than [`MAX_CONDITION_DEPTH`].
    #[must_use]
    pub fn split(&self, statute: &Statute) -> Option<Vec<Statute>> {
        if too_deep(statute) {
            return None;
        }
        let position = statute
            .preconditions
            .iter()
            .position(|c| matches!(c, Condition::Or(..)))?;
        let mut alternatives = Vec::new();
        let mut stack = vec![&statute.preconditions[position]];
        while let Some(node) = stack.pop() {
            match node {
                Condition::Or(left, right) => {
                    stack.push(right);
                    stack.push(left);
                }
                other => alternatives.push(other.clone()),
            }
        }
        Some(
            alternatives
                .into_iter()
                .enumerate()
                .map(|(n, alternative)| {
                    let mut part = statute.clone();
                    part.id = format!("{}-part-{}", statute.id, n + 1);
                    part.preconditions[position] = alternative;
                    part
                })
                .collect(),
        )
    }
}

/// The largest number of condition nodes [`StatuteOptimizer::simplify`]
/// works on: every connective costs up to two entailment decisions.
pub const MAX_SIMPLIFIED_NODES: usize = 200;

fn too_deep(statute: &Statute) -> bool {
    statute_roots(statute)
        .iter()
        .any(|c| c.exceeds_nesting(MAX_CONDITION_DEPTH))
}

fn percent_removed(before: usize, after: usize) -> f64 {
    if before == 0 {
        0.0
    } else {
        before.saturating_sub(after) as f64 * 100.0 / before as f64
    }
}

fn conjunction(conditions: &[Condition]) -> Option<Condition> {
    conditions
        .iter()
        .cloned()
        .reduce(|a, b| Condition::And(Box::new(a), Box::new(b)))
}

/// Drops the sides of connectives that the other side makes superfluous.
/// Recursion is bounded: callers check the nesting first.
fn simplify_condition(condition: &Condition) -> Condition {
    match condition {
        Condition::Not(inner) => match simplify_condition(inner) {
            Condition::Not(twice) => *twice,
            other => Condition::Not(Box::new(other)),
        },
        Condition::And(left, right) => {
            let (l, r) = (simplify_condition(left), simplify_condition(right));
            if entails(&l, &r).is_yes() {
                l
            } else if entails(&r, &l).is_yes() {
                r
            } else {
                Condition::And(Box::new(l), Box::new(r))
            }
        }
        Condition::Or(left, right) => {
            let (l, r) = (simplify_condition(left), simplify_condition(right));
            if entails(&l, &r).is_yes() {
                r
            } else if entails(&r, &l).is_yes() {
                l
            } else {
                Condition::Or(Box::new(l), Box::new(r))
            }
        }
        other => other.clone(),
    }
}

/// Optimization proposal
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizationProposal {
    /// Proposal ID
    pub id: String,
    /// Statute ID
    pub statute_id: String,
    /// Type of optimization
    pub optimization_type: OptimizationType,
    /// Description
    pub description: String,
    /// The share of condition nodes that disappear, in percent
    pub complexity_reduction: f64,
    /// Confidence score (0.0-1.0)
    pub confidence: f64,
}

/// Type of optimization
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OptimizationType {
    /// Remove redundant provisions
    RedundancyRemoval,
    /// Reduce complexity
    ComplexityReduction,
    /// Refactor structure
    Refactoring,
    /// Update language
    LanguageModernization,
}
