//! Semantic diff: Understanding meaning changes in statutes.
//!
//! This module goes beyond structural differences to understand the
//! semantic meaning and legal implications of statute changes.
//!
//! # Example
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
//! use legalis_diff::{diff, semantic::analyze_semantic_diff};
//!
//! let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"))
//!     .with_precondition(Condition::Age {
//!         operator: ComparisonOp::GreaterOrEqual,
//!         value: 21,
//!     });
//!
//! let mut new = old.clone();
//! new.preconditions[0] = Condition::Age {
//!     operator: ComparisonOp::GreaterOrEqual,
//!     value: 18, // Relaxed age requirement
//! };
//!
//! let structural = diff(&old, &new).unwrap();
//! let semantic = analyze_semantic_diff(&structural);
//!
//! // Detects that this is a scope expansion
//! assert!(semantic.semantic_impact.eligibility_broadened);
//! ```
//!
//! # What is decided and what is a rule
//!
//! Whether a change of a condition widens or narrows the group of persons it
//! covers is decided by looking at the conditions themselves
//! ([`compare_requirement`]); [`compare_eligibility`] and [`check_equivalence`]
//! do the same for whole statutes. A change that cannot be decided is reported
//! as [`SemanticChangeType::IntentChange`], so that nobody takes it for a
//! rewording. Severity levels, scores and confidences are fixed weights of the
//! rules of this module; they are not measured.
//!
//! How many people a change affects needs data: see
//! [`measure_population_change`].

mod effects;
mod eligibility;
mod population;
#[cfg(test)]
mod tests;

pub use eligibility::{
    EligibilityChange, Equivalence, check_equivalence, compare_eligibility, compare_requirement,
};
pub use population::{
    PopulationChange, analyze_semantic_diff_with_population, measure_population_change,
};

use crate::debug_text;
use crate::fields::{MetadataField, metadata_decides_applicability, metadata_field};
use crate::{Change, ChangeTarget, ChangeType, StatuteDiff};
use effects::{EffectChange, effect_change, same_wording};
use eligibility::{Literal, compare};
use legalis_core::{Condition, Statute, StatuteException};
use serde::{Deserialize, Serialize};

/// Semantic change classification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SemanticChangeType {
    /// Changes that preserve the same legal meaning (e.g., rewording).
    MeaningPreserving,
    /// Changes that broaden eligibility or scope.
    ScopeExpansion,
    /// Changes that narrow eligibility or scope.
    ScopeReduction,
    /// Changes that alter the legal intent: another consequence, other persons
    /// instead of more or fewer, or a change that could not be decided.
    IntentChange,
    /// Changes that clarify ambiguous language without changing meaning.
    Clarification,
    /// Technical or administrative corrections.
    TechnicalCorrection,
}

/// Semantic analysis of a statute diff.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticDiff {
    /// The original structural diff.
    pub structural_diff: StatuteDiff,
    /// Semantic classification of changes.
    pub semantic_changes: Vec<SemanticChange>,
    /// Overall semantic impact.
    pub semantic_impact: SemanticImpact,
    /// Detected legal patterns.
    pub patterns: Vec<LegalPattern>,
    /// Quantified metrics for condition changes.
    pub relaxation_metrics: RelaxationMetrics,
    /// Effect scope quantification.
    pub scope_metrics: ScopeMetrics,
    /// Breaking change classification.
    pub breaking_classification: BreakingChangeClassification,
}

/// A single semantic change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticChange {
    /// The structural change.
    pub structural_change: Change,
    /// Semantic classification.
    pub semantic_type: SemanticChangeType,
    /// Explanation of the semantic meaning.
    pub explanation: String,
    /// How much the rule behind the classification leaves open: 1.0 where it
    /// was decided from the conditions, otherwise a fixed value per rule. Not
    /// a measured frequency.
    pub confidence: f64,
}

/// Overall semantic impact assessment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticImpact {
    /// Whether the legal intent fundamentally changed.
    pub intent_changed: bool,
    /// Whether eligibility was broadened.
    pub eligibility_broadened: bool,
    /// Whether eligibility was narrowed.
    pub eligibility_narrowed: bool,
    /// Whether the change is primarily clarifying.
    pub primarily_clarifying: bool,
    /// Aggregate confidence score.
    pub overall_confidence: f64,
}

/// Detected legal patterns in changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegalPattern {
    /// Pattern name.
    pub name: String,
    /// Pattern description.
    pub description: String,
    /// Related changes.
    pub related_changes: Vec<usize>,
}

/// Quantified metrics for condition relaxation/tightening.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelaxationMetrics {
    /// Total number of conditions relaxed.
    pub relaxed_count: usize,
    /// Total number of conditions tightened.
    pub tightened_count: usize,
    /// Net relaxation score (-1.0 = fully tightened, +1.0 = fully relaxed).
    pub net_score: f64,
    /// Quantified impact per condition.
    pub per_condition_impact: Vec<ConditionImpact>,
}

/// Impact of a single condition change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionImpact {
    /// Index of the condition.
    pub index: usize,
    /// The direction: 1.0 when more persons can meet the condition, -1.0 when
    /// fewer can, 0.0 when the same can, when some gain and others lose, or
    /// when it was not decided. It says nothing about how many.
    pub relaxation_score: f64,
    /// By how many percent the number of persons who meet this condition, taken
    /// on its own, changes in a given population
    /// ([`analyze_semantic_diff_with_population`]). Not a number (NaN) when
    /// there is no population, or when nobody in it met the old condition.
    /// JSON has no NaN: it is written, and read back, as `null`.
    #[serde(deserialize_with = "number_or_null")]
    pub estimated_population_change: f64,
    /// Description of the impact.
    pub description: String,
}

/// Quantified metrics for effect scope changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeMetrics {
    /// Whether the effect scope changed.
    pub scope_changed: bool,
    /// Scope change magnitude (0.0 to 1.0).
    pub magnitude: f64,
    /// Direction of scope change.
    pub direction: ScopeDirection,
    /// Description of the scope change.
    pub description: String,
}

/// Direction of scope change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeDirection {
    /// No change in scope.
    Unchanged,
    /// Scope expanded.
    Expanded,
    /// Scope contracted.
    Contracted,
    /// Mixed (some expanded, some contracted).
    Mixed,
}

/// Breaking change classification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakingChangeClassification {
    /// Whether this is a breaking change.
    pub is_breaking: bool,
    /// Breaking change level.
    pub level: BreakingLevel,
    /// Specific breaking change types detected.
    pub breaking_types: Vec<BreakingType>,
    /// Backward compatibility score (0.0 to 1.0, where 1.0 is fully compatible).
    pub compatibility_score: f64,
    /// Migration difficulty (0.0 to 1.0, where 1.0 is extremely difficult).
    pub migration_difficulty: f64,
}

/// Breaking change severity level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BreakingLevel {
    /// No breaking changes.
    None,
    /// Minor breaking changes (edge cases).
    Minor,
    /// Moderate breaking changes (some users affected).
    Moderate,
    /// Major breaking changes (many users affected).
    Major,
    /// Critical breaking changes (all users affected).
    Critical,
}

/// Types of breaking changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BreakingType {
    /// Effect type changed (e.g., Grant to Revoke).
    EffectTypeChange,
    /// New mandatory preconditions added.
    NewMandatoryConditions,
    /// Existing conditions tightened.
    TightenedConditions,
    /// Discretion requirements changed.
    DiscretionChange,
    /// Outcome fundamentally altered.
    OutcomeChange,
    /// Legal intent changed.
    IntentChange,
}

/// Performs semantic analysis on a statute diff.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
/// use legalis_diff::{diff, semantic::analyze_semantic_diff};
///
/// let old = Statute::new(
///     "benefit",
///     "Old Title",
///     Effect::new(EffectType::Grant, "Benefit"),
/// ).with_precondition(Condition::Age {
///     operator: ComparisonOp::GreaterOrEqual,
///     value: 18,
/// });
///
/// let mut new = old.clone();
/// new.preconditions.clear(); // Removing condition = scope expansion
///
/// let structural_diff = diff(&old, &new).unwrap();
/// let semantic = analyze_semantic_diff(&structural_diff);
///
/// assert!(semantic.semantic_impact.eligibility_broadened);
/// ```
pub fn analyze_semantic_diff(diff: &StatuteDiff) -> SemanticDiff {
    let mut semantic_changes = Vec::new();
    let mut patterns = Vec::new();

    // Analyze each change semantically
    for change in &diff.changes {
        semantic_changes.push(analyze_semantic_change(change));
    }

    // Detect patterns
    patterns.extend(detect_eligibility_patterns(&semantic_changes));
    patterns.extend(detect_clarification_patterns(&semantic_changes));
    patterns.extend(detect_scope_patterns(&semantic_changes));

    // Compute overall impact
    let semantic_impact = compute_semantic_impact(&semantic_changes);

    // Compute relaxation metrics
    let relaxation_metrics = compute_relaxation_metrics(&semantic_changes);

    // Compute scope metrics
    let scope_metrics = compute_scope_metrics(&diff.changes, &semantic_changes);

    // Classify breaking changes
    let breaking_classification = classify_breaking_changes(diff, &semantic_changes);

    SemanticDiff {
        structural_diff: diff.clone(),
        semantic_changes,
        semantic_impact,
        patterns,
        relaxation_metrics,
        scope_metrics,
        breaking_classification,
    }
}

/// Analyzes the semantic meaning of a single change.
pub(crate) fn analyze_semantic_change(change: &Change) -> SemanticChange {
    match &change.target {
        ChangeTarget::Title => {
            // Title changes are usually clarifications or technical corrections
            let is_minor = change.old_value.as_ref().zip(change.new_value.as_ref())
                .map(|(old, new)| {
                    // Check if it's just case or punctuation changes
                    old.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>() ==
                    new.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>()
                })
                .unwrap_or(false);

            if is_minor {
                SemanticChange {
                    structural_change: change.clone(),
                    semantic_type: SemanticChangeType::TechnicalCorrection,
                    explanation: "Minor formatting or punctuation change to title".to_string(),
                    confidence: 0.95,
                }
            } else {
                SemanticChange {
                    structural_change: change.clone(),
                    semantic_type: SemanticChangeType::Clarification,
                    explanation: "Title updated to better reflect statute's purpose".to_string(),
                    confidence: 0.7,
                }
            }
        }

        ChangeTarget::Precondition { .. } => analyze_literal_change(change),

        ChangeTarget::Effect => {
            let (semantic_type, explanation, confidence) = match effect_change(change) {
                EffectChange::Type => (
                    SemanticChangeType::IntentChange,
                    "Effect type changed, fundamentally altering the statute's purpose",
                    1.0,
                ),
                EffectChange::Terms => (
                    SemanticChangeType::IntentChange,
                    "Effect parameters or figures changed, altering what the statute provides",
                    1.0,
                ),
                EffectChange::Same => (
                    SemanticChangeType::MeaningPreserving,
                    "Effect is the same apart from capitals and spaces in its description",
                    1.0,
                ),
                EffectChange::Wording => (
                    SemanticChangeType::IntentChange,
                    "Effect described in other words; whether they mean the same was not decided",
                    0.5,
                ),
                EffectChange::Unknown => (
                    SemanticChangeType::IntentChange,
                    "Effect changed; the change does not state it in a readable form",
                    0.5,
                ),
            };
            SemanticChange {
                structural_change: change.clone(),
                semantic_type,
                explanation: explanation.to_string(),
                confidence,
            }
        }

        ChangeTarget::DiscretionLogic => {
            match change.change_type {
                ChangeType::Added => SemanticChange {
                    structural_change: change.clone(),
                    semantic_type: SemanticChangeType::IntentChange,
                    explanation: "Added human discretion requirement, changing from deterministic to judgment-based".to_string(),
                    confidence: 0.95,
                },
                ChangeType::Removed => SemanticChange {
                    structural_change: change.clone(),
                    semantic_type: SemanticChangeType::IntentChange,
                    explanation: "Removed human discretion, making the statute fully deterministic".to_string(),
                    confidence: 0.95,
                },
                ChangeType::Modified => {
                    let texts = change.old_value.as_deref().zip(change.new_value.as_deref());
                    let (semantic_type, explanation, confidence) =
                        if texts.is_some_and(|(old, new)| same_wording(old, new)) {
                            (
                                SemanticChangeType::MeaningPreserving,
                                "Discretion criteria are the same apart from capitals and spaces",
                                1.0,
                            )
                        } else {
                            (
                                SemanticChangeType::IntentChange,
                                "Discretion criteria changed; whether they mean the same was not decided",
                                0.5,
                            )
                        };
                    SemanticChange {
                        structural_change: change.clone(),
                        semantic_type,
                        explanation: explanation.to_string(),
                        confidence,
                    }
                }
                ChangeType::Reordered => SemanticChange {
                    structural_change: change.clone(),
                    semantic_type: SemanticChangeType::TechnicalCorrection,
                    explanation: "Discretion logic reordered without semantic change".to_string(),
                    confidence: 0.6,
                },
            }
        }

        target if metadata_field(target) == Some(MetadataField::Exception) => {
            analyze_literal_change(change)
        }

        target
            if metadata_decides_applicability(target)
                && change.change_type != ChangeType::Reordered =>
        {
            SemanticChange {
                structural_change: change.clone(),
                semantic_type: SemanticChangeType::IntentChange,
                explanation: "Changes when, where or to whom the statute applies".to_string(),
                confidence: 0.9,
            }
        }

        ChangeTarget::Metadata { .. } => SemanticChange {
            structural_change: change.clone(),
            semantic_type: SemanticChangeType::TechnicalCorrection,
            explanation: "Metadata update with no legal impact".to_string(),
            confidence: 0.99,
        },
    }
}

/// Reads a number that may be NaN: JSON writes that as `null`.
pub(crate) fn number_or_null<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<f64, D::Error> {
    if deserializer.is_human_readable() {
        Option::<f64>::deserialize(deserializer).map(|number| number.unwrap_or(f64::NAN))
    } else {
        f64::deserialize(deserializer)
    }
}

/// What a change of a precondition or an exception demands before and after,
/// if its texts can be read.
fn literals_of(change: &Change) -> Option<(Vec<Literal>, Vec<Literal>)> {
    let is_exception = metadata_field(&change.target) == Some(MetadataField::Exception);
    let read = |text: &Option<String>| {
        let Some(text) = text else {
            return Some(Vec::new());
        };
        Some(vec![if is_exception {
            Literal::exception(&debug_text::read::<StatuteException>(text)?.condition)
        } else {
            Literal::requirement(&debug_text::read::<Condition>(text)?)
        }])
    };
    let (old, new) = (read(&change.old_value)?, read(&change.new_value)?);
    let complete = match change.change_type {
        ChangeType::Added => old.is_empty() && !new.is_empty(),
        ChangeType::Removed => !old.is_empty() && new.is_empty(),
        ChangeType::Modified | ChangeType::Reordered => !old.is_empty() && !new.is_empty(),
    };
    complete.then_some((old, new))
}

/// How a change of a precondition or an exception moves the group of persons
/// it covers, taken on its own.
///
/// This reads the values out of the texts of the change; texts that are not
/// those of [`crate::diff`] are undecided.
pub(crate) fn direction_of(change: &Change) -> EligibilityChange {
    match literals_of(change) {
        Some((old, new)) => compare(&old, &new),
        None => EligibilityChange::Undecided {
            reason: "the change does not state its values in a readable form".to_string(),
        },
    }
}

/// Classifies a change of a precondition or an exception.
fn analyze_literal_change(change: &Change) -> SemanticChange {
    let is_exception = metadata_field(&change.target) == Some(MetadataField::Exception);
    let name = if is_exception {
        "Exception"
    } else {
        "Precondition"
    };
    let (semantic_type, explanation, confidence) = match (change.change_type, direction_of(change))
    {
        (ChangeType::Reordered, _) => (
            SemanticChangeType::MeaningPreserving,
            format!("{name} order changed without affecting logic"),
            1.0,
        ),
        (_, EligibilityChange::Unchanged) => (
            SemanticChangeType::MeaningPreserving,
            format!("{name} changed, but it covers the same persons as before"),
            1.0,
        ),
        // Whatever it says, one more demand cannot let anybody in, and one
        // less cannot keep anybody out.
        (ChangeType::Added, _) => (
            SemanticChangeType::ScopeReduction,
            format!(
                "New {} added, reducing eligible population",
                name.to_lowercase()
            ),
            0.9,
        ),
        (ChangeType::Removed, _) => (
            SemanticChangeType::ScopeExpansion,
            format!("{name} removed, expanding eligible population"),
            0.9,
        ),
        (_, EligibilityChange::Broadened { example }) => (
            SemanticChangeType::ScopeExpansion,
            format!("{name} relaxed, broadening eligibility; newly covered: {example}"),
            1.0,
        ),
        (_, EligibilityChange::Narrowed { example }) => (
            SemanticChangeType::ScopeReduction,
            format!("{name} tightened, narrowing eligibility; no longer covered: {example}"),
            1.0,
        ),
        (_, EligibilityChange::Shifted { gained, lost }) => (
            SemanticChangeType::IntentChange,
            format!("{name} now covers other persons; gained: {gained}; lost: {lost}"),
            1.0,
        ),
        (_, EligibilityChange::Undecided { reason }) => (
            SemanticChangeType::IntentChange,
            format!("{name} modified; whom this affects was not decided: {reason}"),
            0.5,
        ),
    };
    SemanticChange {
        structural_change: change.clone(),
        semantic_type,
        explanation,
        confidence,
    }
}

/// Detects eligibility expansion/reduction patterns.
fn detect_eligibility_patterns(changes: &[SemanticChange]) -> Vec<LegalPattern> {
    let mut patterns = Vec::new();

    // Check if multiple changes expand eligibility
    let expansion_indices: Vec<usize> = changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.semantic_type == SemanticChangeType::ScopeExpansion)
        .map(|(i, _)| i)
        .collect();

    if expansion_indices.len() > 1 {
        patterns.push(LegalPattern {
            name: "Coordinated Eligibility Expansion".to_string(),
            description: "Multiple changes work together to broaden who qualifies".to_string(),
            related_changes: expansion_indices,
        });
    }

    // Check if multiple changes reduce eligibility
    let reduction_indices: Vec<usize> = changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.semantic_type == SemanticChangeType::ScopeReduction)
        .map(|(i, _)| i)
        .collect();

    if reduction_indices.len() > 1 {
        patterns.push(LegalPattern {
            name: "Coordinated Eligibility Restriction".to_string(),
            description: "Multiple changes work together to narrow who qualifies".to_string(),
            related_changes: reduction_indices,
        });
    }

    patterns
}

/// Detects clarification patterns.
fn detect_clarification_patterns(changes: &[SemanticChange]) -> Vec<LegalPattern> {
    let mut patterns = Vec::new();

    let clarification_indices: Vec<usize> = changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.semantic_type == SemanticChangeType::Clarification)
        .map(|(i, _)| i)
        .collect();

    if clarification_indices.len() >= changes.len() / 2 && !clarification_indices.is_empty() {
        patterns.push(LegalPattern {
            name: "Clarification Amendment".to_string(),
            description: "Changes primarily clarify existing intent without altering legal effect"
                .to_string(),
            related_changes: clarification_indices,
        });
    }

    patterns
}

/// Detects scope change patterns.
fn detect_scope_patterns(changes: &[SemanticChange]) -> Vec<LegalPattern> {
    let mut patterns = Vec::new();

    let has_expansion = changes
        .iter()
        .any(|c| c.semantic_type == SemanticChangeType::ScopeExpansion);
    let has_reduction = changes
        .iter()
        .any(|c| c.semantic_type == SemanticChangeType::ScopeReduction);

    if has_expansion && has_reduction {
        let related: Vec<usize> = changes
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.semantic_type == SemanticChangeType::ScopeExpansion
                    || c.semantic_type == SemanticChangeType::ScopeReduction
            })
            .map(|(i, _)| i)
            .collect();

        patterns.push(LegalPattern {
            name: "Mixed Scope Adjustment".to_string(),
            description: "Changes both expand and restrict eligibility, likely targeting different populations".to_string(),
            related_changes: related,
        });
    }

    patterns
}

/// Computes overall semantic impact.
fn compute_semantic_impact(changes: &[SemanticChange]) -> SemanticImpact {
    let intent_changed = changes
        .iter()
        .any(|c| c.semantic_type == SemanticChangeType::IntentChange);

    let eligibility_broadened = changes
        .iter()
        .any(|c| c.semantic_type == SemanticChangeType::ScopeExpansion);

    let eligibility_narrowed = changes
        .iter()
        .any(|c| c.semantic_type == SemanticChangeType::ScopeReduction);

    let clarifying_count = changes
        .iter()
        .filter(|c| c.semantic_type == SemanticChangeType::Clarification)
        .count();

    let primarily_clarifying = if !changes.is_empty() {
        clarifying_count as f64 / changes.len() as f64 > 0.5
    } else {
        false
    };

    let overall_confidence = if !changes.is_empty() {
        changes.iter().map(|c| c.confidence).sum::<f64>() / changes.len() as f64
    } else {
        1.0
    };

    SemanticImpact {
        intent_changed,
        eligibility_broadened,
        eligibility_narrowed,
        primarily_clarifying,
        overall_confidence,
    }
}

/// Checks if two statutes are semantically equivalent.
///
/// Two statutes are considered semantically equivalent if they have the same
/// legal effect despite potential differences in form or titles. The answer is
/// `true` only when that was decided; [`check_equivalence`] tells "no" from
/// "not decided" and gives the reason.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::semantic::are_semantically_equivalent;
///
/// let statute1 = Statute::new("law", "Title A", Effect::new(EffectType::Grant, "Benefit"));
/// let mut statute2 = statute1.clone();
/// statute2.title = "Title B".to_string(); // Different title, same semantics
///
/// assert!(are_semantically_equivalent(&statute1, &statute2));
/// ```
pub fn are_semantically_equivalent(old: &Statute, new: &Statute) -> bool {
    check_equivalence(old, new) == Equivalence::Equivalent
}

/// Computes relaxation/tightening metrics for condition changes.
fn compute_relaxation_metrics(semantic_changes: &[SemanticChange]) -> RelaxationMetrics {
    let mut relaxed_count = 0;
    let mut tightened_count = 0;
    let mut per_condition_impact = Vec::new();

    for semantic in semantic_changes {
        let ChangeTarget::Precondition { index } = semantic.structural_change.target else {
            continue;
        };
        let relaxation_score = match semantic.semantic_type {
            SemanticChangeType::ScopeExpansion => {
                relaxed_count += 1;
                1.0
            }
            SemanticChangeType::ScopeReduction => {
                tightened_count += 1;
                -1.0
            }
            _ => 0.0,
        };
        per_condition_impact.push(ConditionImpact {
            index,
            relaxation_score,
            estimated_population_change: f64::NAN,
            description: semantic.explanation.clone(),
        });
    }

    let directed = relaxed_count + tightened_count;
    let net_score = if directed > 0 {
        (relaxed_count as f64 - tightened_count as f64) / directed as f64
    } else {
        0.0
    };

    RelaxationMetrics {
        relaxed_count,
        tightened_count,
        net_score,
        per_condition_impact,
    }
}

/// Computes scope metrics for effect changes.
fn compute_scope_metrics(changes: &[Change], semantic_changes: &[SemanticChange]) -> ScopeMetrics {
    let mut scope_changed = false;
    let mut expansion_count = 0;
    let mut contraction_count = 0;
    let mut total_magnitude = 0.0;
    let mut descriptions = Vec::new();

    for (change, semantic) in changes.iter().zip(semantic_changes.iter()) {
        match semantic.semantic_type {
            SemanticChangeType::ScopeExpansion => {
                scope_changed = true;
                expansion_count += 1;
                total_magnitude += 0.5;
                descriptions.push("Scope expanded".to_string());
            }
            SemanticChangeType::ScopeReduction => {
                scope_changed = true;
                contraction_count += 1;
                total_magnitude += 0.5;
                descriptions.push("Scope contracted".to_string());
            }
            SemanticChangeType::IntentChange => {
                if matches!(change.target, ChangeTarget::Effect) {
                    scope_changed = true;
                    total_magnitude += 1.0;
                    descriptions.push("Effect fundamentally changed".to_string());
                }
            }
            _ => {}
        }
    }

    let direction = if expansion_count > 0 && contraction_count > 0 {
        ScopeDirection::Mixed
    } else if expansion_count > 0 {
        ScopeDirection::Expanded
    } else if contraction_count > 0 {
        ScopeDirection::Contracted
    } else {
        ScopeDirection::Unchanged
    };

    let magnitude = (total_magnitude / (changes.len() as f64 + 1.0)).min(1.0);

    let description = if descriptions.is_empty() {
        "No scope changes detected".to_string()
    } else {
        descriptions.join("; ")
    };

    ScopeMetrics {
        scope_changed,
        magnitude,
        direction,
        description,
    }
}

/// Classifies breaking changes.
fn classify_breaking_changes(
    diff: &StatuteDiff,
    semantic_changes: &[SemanticChange],
) -> BreakingChangeClassification {
    let mut breaking_types = Vec::new();
    let mut severity_score = 0.0;

    // Check for effect type changes
    for change in &diff.changes {
        if matches!(change.target, ChangeTarget::Effect)
            && change.change_type == ChangeType::Modified
        {
            match effect_change(change) {
                EffectChange::Type | EffectChange::Unknown => {
                    breaking_types.push(BreakingType::EffectTypeChange);
                    severity_score += 1.0;
                }
                EffectChange::Terms | EffectChange::Wording => {
                    breaking_types.push(BreakingType::OutcomeChange);
                    severity_score += 0.6;
                }
                EffectChange::Same => {}
            }
        }
    }

    // Check for new mandatory conditions
    let new_conditions = diff
        .changes
        .iter()
        .filter(|c| {
            matches!(c.target, ChangeTarget::Precondition { .. })
                && c.change_type == ChangeType::Added
        })
        .count();

    if new_conditions > 0 {
        breaking_types.push(BreakingType::NewMandatoryConditions);
        severity_score += 0.7 * new_conditions as f64;
    }

    // Whatever else shuts somebody out: a tightened precondition, or an
    // exception that is new or wider.
    let tightened = semantic_changes
        .iter()
        .filter(|sc| {
            let change = &sc.structural_change;
            sc.semantic_type == SemanticChangeType::ScopeReduction
                && !(matches!(change.target, ChangeTarget::Precondition { .. })
                    && change.change_type == ChangeType::Added)
        })
        .count();

    if tightened > 0 {
        breaking_types.push(BreakingType::TightenedConditions);
        severity_score += 0.5 * tightened as f64;
    }

    // Check for discretion changes
    if diff.impact.discretion_changed {
        breaking_types.push(BreakingType::DiscretionChange);
        severity_score += 0.8;
    }

    // Check for intent changes
    let has_intent_change = semantic_changes
        .iter()
        .any(|sc| sc.semantic_type == SemanticChangeType::IntentChange);

    if has_intent_change {
        breaking_types.push(BreakingType::IntentChange);
        severity_score += 0.9;
    }

    // Determine breaking level
    let level = if severity_score >= 2.0 {
        BreakingLevel::Critical
    } else if severity_score >= 1.5 {
        BreakingLevel::Major
    } else if severity_score >= 0.8 {
        BreakingLevel::Moderate
    } else if severity_score >= 0.3 {
        BreakingLevel::Minor
    } else {
        BreakingLevel::None
    };

    let is_breaking = !breaking_types.is_empty();

    // Calculate compatibility score (inverse of severity)
    let compatibility_score = (1.0 - (severity_score / 3.0).min(1.0)).max(0.0);

    // Calculate migration difficulty
    let migration_difficulty = if breaking_types.contains(&BreakingType::EffectTypeChange) {
        0.9
    } else if breaking_types.len() >= 3 {
        0.7
    } else if breaking_types.len() >= 2 {
        0.5
    } else if breaking_types.len() == 1 {
        0.3
    } else {
        0.0
    };

    BreakingChangeClassification {
        is_breaking,
        level,
        breaking_types,
        compatibility_score,
        migration_difficulty,
    }
}

/// Detects intent-preserving refactoring.
///
/// Returns true if changes are purely refactoring without changing legal intent.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, semantic::is_intent_preserving_refactoring};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.title = "Improved Title".to_string(); // Just rewording
///
/// let diff_result = diff(&old, &new).unwrap();
/// assert!(is_intent_preserving_refactoring(&diff_result));
/// ```
pub fn is_intent_preserving_refactoring(diff: &StatuteDiff) -> bool {
    let semantic = analyze_semantic_diff(diff);

    // Check if all changes are meaning-preserving or technical corrections
    let all_preserving = semantic.semantic_changes.iter().all(|sc| {
        matches!(
            sc.semantic_type,
            SemanticChangeType::MeaningPreserving
                | SemanticChangeType::TechnicalCorrection
                | SemanticChangeType::Clarification
        )
    });

    // Check that there are no breaking changes
    let no_breaking = !semantic.breaking_classification.is_breaking;

    // Check that intent hasn't changed
    let intent_preserved = !semantic.semantic_impact.intent_changed;

    all_preserving && no_breaking && intent_preserved
}
