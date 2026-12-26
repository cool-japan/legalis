//! Three-way merge support for concurrent statute amendments.
//!
//! This module provides functionality for merging concurrent changes
//! to statutes, detecting conflicts, and applying merge strategies.
//!
//! # Example
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType};
//! use legalis_diff::merge::{three_way_merge, MergeStrategy};
//!
//! // Common base version
//! let base = Statute::new("law", "Original Title", Effect::new(EffectType::Grant, "Benefit"));
//!
//! // Our version - change title
//! let mut ours = base.clone();
//! ours.title = "Our New Title".to_string();
//!
//! // Their version - different title change
//! let mut theirs = base.clone();
//! theirs.title = "Their New Title".to_string();
//!
//! // Merge with strategy
//! let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Ours).unwrap();
//!
//! // Check if there were conflicts
//! if !result.clean {
//!     println!("Conflicts: {}", result.conflicts.len());
//! }
//! ```

use crate::{DiffError, DiffResult};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};

mod fields;
mod lists;

use fields::{Choose, Merger, Versions, by_strategy, merge_statutes};

/// Merge strategy for resolving conflicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeStrategy {
    /// Prefer changes from "ours" (current branch).
    Ours,
    /// Prefer changes from "theirs" (incoming branch).
    Theirs,
    /// Attempt to combine both changes (union).
    Union,
    /// Fail on any conflict (manual resolution required).
    Strict,
}

/// Result of a merge operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeResult {
    /// The merged statute.
    pub statute: Statute,
    /// List of conflicts encountered.
    pub conflicts: Vec<MergeConflict>,
    /// Whether the merge was successful without conflicts.
    pub clean: bool,
}

/// A conflict during merge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeConflict {
    /// Type of conflict.
    pub conflict_type: ConflictType,
    /// Description of the conflict.
    pub description: String,
    /// How the conflict was resolved (if resolved).
    pub resolution: Option<ConflictResolution>,
}

/// Type of merge conflict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictType {
    /// Title changed in both branches.
    TitleConflict,
    /// Precondition modified in both branches, or removed in one and modified
    /// in the other. The index is its position in the base.
    PreconditionConflict { index: usize },
    /// Effect changed in both branches.
    EffectConflict,
    /// Discretion logic changed in both branches.
    DiscretionConflict,
    /// Different versions of one precondition added in both branches, or,
    /// without a base, a precondition that only one branch has.
    PreconditionAddModifyConflict,
    /// Any other field (exceptions, dates of validity, version, jurisdiction,
    /// derivation sources, entity types) or the order of the preconditions
    /// changed differently in both branches. The description names it.
    IncompatibleChanges,
}

/// How a conflict was resolved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ConflictResolution {
    /// Used value from "ours".
    UsedOurs,
    /// Used value from "theirs".
    UsedTheirs,
    /// Combined both values.
    Combined,
    /// Left unresolved (requires manual intervention).
    Unresolved,
}

/// Conflict resolution suggestion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolutionSuggestion {
    /// Type of resolution.
    pub resolution_type: ConflictResolution,
    /// Confidence in this suggestion (0.0 to 1.0).
    pub confidence: f64,
    /// Explanation of why this resolution is suggested.
    pub rationale: String,
    /// Potential risks of this resolution.
    pub risks: Vec<String>,
}

/// Merge preview with impact assessment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergePreview {
    /// Predicted conflicts.
    pub predicted_conflicts: Vec<MergeConflict>,
    /// Impact assessment of the merge.
    pub impact: MergeImpact,
    /// Suggestions for conflict resolution.
    pub suggestions: Vec<(usize, Vec<ResolutionSuggestion>)>,
    /// Whether the merge can proceed without a decision: there is no conflict.
    pub safe_to_merge: bool,
}

/// Impact assessment of a merge operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeImpact {
    /// Number of conflicts.
    pub conflict_count: usize,
    /// Severity of the merge.
    pub severity: crate::Severity,
    /// Whether eligibility criteria will change.
    pub affects_eligibility: bool,
    /// Whether the effect will change.
    pub affects_outcome: bool,
    /// Description of the impact.
    pub description: String,
}

/// History entry for merge operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeHistoryEntry {
    /// Timestamp of the merge.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Strategy used for the merge.
    pub strategy: MergeStrategy,
    /// Number of conflicts encountered.
    pub conflict_count: usize,
    /// Whether the merge was clean.
    pub was_clean: bool,
    /// Conflicts encountered.
    pub conflicts: Vec<MergeConflict>,
}

/// Merge history tracker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeHistory {
    /// List of merge operations.
    pub entries: Vec<MergeHistoryEntry>,
}

impl MergeHistory {
    /// Creates a new merge history tracker.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Adds a merge result to the history.
    pub fn add_entry(&mut self, result: &MergeResult, strategy: MergeStrategy) {
        self.add_entry_at(result, strategy, &SystemClock);
    }

    /// Adds a merge result to the history, at the time of a clock.
    pub fn add_entry_at(
        &mut self,
        result: &MergeResult,
        strategy: MergeStrategy,
        clock: &dyn Clock,
    ) {
        self.entries.push(MergeHistoryEntry {
            timestamp: clock.now(),
            strategy,
            conflict_count: result.conflicts.len(),
            was_clean: result.clean,
            conflicts: result.conflicts.clone(),
        });
    }

    /// Gets the total number of merges.
    pub fn total_merges(&self) -> usize {
        self.entries.len()
    }

    /// Gets the number of clean merges.
    pub fn clean_merges(&self) -> usize {
        self.entries.iter().filter(|e| e.was_clean).count()
    }

    /// Gets the number of conflicted merges.
    pub fn conflicted_merges(&self) -> usize {
        self.entries.iter().filter(|e| !e.was_clean).count()
    }
}

impl Default for MergeHistory {
    fn default() -> Self {
        Self::new()
    }
}

/// Performs a three-way merge of statutes.
///
/// Every field is merged. A field, or a precondition, that only one side
/// changed follows that side under every strategy, deletions included; what
/// both sides changed differently is a conflict, which the strategy resolves.
/// Under [`MergeStrategy::Union`] a field that has no combination (title,
/// effect, dates, version, jurisdiction, two versions of one exception) keeps
/// ours, and the conflict says so. [`MergeStrategy::Strict`] leaves every
/// conflict unresolved with ours in place.
///
/// Preconditions all have to hold, so two different ones added on either side
/// are both kept without a conflict, unless they are versions of one another
/// (two lower age bounds).
///
/// # Arguments
/// * `base` - The common ancestor statute
/// * `ours` - Our version of the statute
/// * `theirs` - Their version of the statute
/// * `strategy` - The merge strategy to use
///
/// # Returns
/// A `MergeResult` containing the merged statute and any conflicts.
pub fn three_way_merge(
    base: &Statute,
    ours: &Statute,
    theirs: &Statute,
    strategy: MergeStrategy,
) -> DiffResult<MergeResult> {
    // Verify all statutes have the same ID
    if base.id != ours.id || base.id != theirs.id {
        return Err(DiffError::InvalidComparison(
            "Cannot merge statutes with different IDs".to_string(),
        ));
    }

    merge_with(Some(base), ours, theirs, &mut by_strategy(strategy))
}

fn merge_with<'a>(
    base: Option<&Statute>,
    ours: &Statute,
    theirs: &Statute,
    choose: &'a mut Choose<'a>,
) -> DiffResult<MergeResult> {
    let mut merger = Merger::new(choose);
    let statute = merge_statutes(base, ours, theirs, &mut merger)?;
    Ok(MergeResult {
        statute,
        clean: merger.conflicts.is_empty(),
        conflicts: merger.conflicts,
    })
}

/// Merges two statutes without a common base.
///
/// Without a base it is unknown which side made a change, so every difference
/// is reported as a conflict and resolved by the strategy. Where the base is
/// known, use [`three_way_merge`].
///
/// # Errors
///
/// [`DiffError::InvalidComparison`] when the ids differ.
pub fn auto_merge(
    ours: &Statute,
    theirs: &Statute,
    strategy: MergeStrategy,
) -> DiffResult<MergeResult> {
    if ours.id != theirs.id {
        return Err(DiffError::InvalidComparison(
            "Cannot merge statutes with different IDs".to_string(),
        ));
    }
    merge_with(None, ours, theirs, &mut by_strategy(strategy))
}

/// Generates a preview of a merge operation with impact assessment.
///
/// This allows you to see what would happen if you merged without actually merging.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::merge::preview_merge;
///
/// let base = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let mut ours = base.clone();
/// ours.title = "Our Title".to_string();
/// let mut theirs = base.clone();
/// theirs.title = "Their Title".to_string();
///
/// let preview = preview_merge(&base, &ours, &theirs).unwrap();
/// assert!(!preview.safe_to_merge || !preview.predicted_conflicts.is_empty());
/// ```
pub fn preview_merge(base: &Statute, ours: &Statute, theirs: &Statute) -> DiffResult<MergePreview> {
    // Perform a trial merge with Strict strategy to detect all conflicts
    let trial_result = three_way_merge(base, ours, theirs, MergeStrategy::Strict)?;

    let conflict_count = trial_result.conflicts.len();
    let severity = if conflict_count == 0 {
        crate::Severity::None
    } else if conflict_count == 1 {
        crate::Severity::Minor
    } else if conflict_count <= 3 {
        crate::Severity::Moderate
    } else {
        crate::Severity::Major
    };

    // Analyze impact
    let our_diff = crate::diff(base, ours)?;
    let their_diff = crate::diff(base, theirs)?;

    let affects_eligibility =
        our_diff.impact.affects_eligibility || their_diff.impact.affects_eligibility;
    let affects_outcome = our_diff.impact.affects_outcome || their_diff.impact.affects_outcome;

    let description = if conflict_count == 0 {
        "Merge can proceed cleanly without conflicts.".to_string()
    } else {
        format!(
            "Merge will encounter {} conflict(s). Manual resolution may be required.",
            conflict_count
        )
    };

    // Generate suggestions for each conflict
    let mut suggestions = Vec::new();
    for (idx, conflict) in trial_result.conflicts.iter().enumerate() {
        suggestions.push((idx, generate_resolution_suggestions(conflict)));
    }

    let safe_to_merge = conflict_count == 0;

    Ok(MergePreview {
        predicted_conflicts: trial_result.conflicts,
        impact: MergeImpact {
            conflict_count,
            severity,
            affects_eligibility,
            affects_outcome,
            description,
        },
        suggestions,
        safe_to_merge,
    })
}

/// Generates resolution suggestions for a conflict.
fn generate_resolution_suggestions(conflict: &MergeConflict) -> Vec<ResolutionSuggestion> {
    let mut suggestions = Vec::new();

    match &conflict.conflict_type {
        ConflictType::TitleConflict => {
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::UsedOurs,
                confidence: 0.5,
                rationale: "Preserve your version of the title".to_string(),
                risks: vec!["May lose clarity from the other version".to_string()],
            });
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::UsedTheirs,
                confidence: 0.5,
                rationale: "Adopt their version of the title".to_string(),
                risks: vec!["May lose your intended changes".to_string()],
            });
        }
        ConflictType::EffectConflict => {
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::UsedOurs,
                confidence: 0.7,
                rationale: "Effects are fundamental - prefer the version you control".to_string(),
                risks: vec!["May create inconsistency with their changes".to_string()],
            });
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::Unresolved,
                confidence: 0.9,
                rationale: "Effect conflicts are critical and should be manually reviewed"
                    .to_string(),
                risks: vec!["Requires manual intervention".to_string()],
            });
        }
        ConflictType::PreconditionConflict { .. } => {
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::Combined,
                confidence: 0.6,
                rationale: "Combine both preconditions if they are compatible".to_string(),
                risks: vec!["May create overly restrictive conditions".to_string()],
            });
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::Unresolved,
                confidence: 0.8,
                rationale: "Precondition conflicts should be carefully reviewed".to_string(),
                risks: vec!["Requires manual intervention".to_string()],
            });
        }
        ConflictType::DiscretionConflict => {
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::Combined,
                confidence: 0.8,
                rationale: "Combine both discretion requirements for comprehensive judgment"
                    .to_string(),
                risks: vec!["May create complex or contradictory guidelines".to_string()],
            });
        }
        ConflictType::PreconditionAddModifyConflict => {
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::Combined,
                confidence: 0.7,
                rationale: "Require every precondition that either branch has".to_string(),
                risks: vec!["May tighten eligibility unexpectedly".to_string()],
            });
        }
        ConflictType::IncompatibleChanges => {
            suggestions.push(ResolutionSuggestion {
                resolution_type: ConflictResolution::Unresolved,
                confidence: 0.95,
                rationale: "Incompatible changes require manual resolution".to_string(),
                risks: vec!["Cannot automatically merge".to_string()],
            });
        }
    }

    suggestions
}

/// Performs a semantic merge that considers the meaning of changes.
///
/// This is smarter than a simple three-way merge as it understands when
/// changes are semantically compatible even if they conflict structurally.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
/// use legalis_diff::merge::semantic_merge;
///
/// let base = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let mut ours = base.clone();
/// ours.title = "Improved Title".to_string();
/// let mut theirs = base.clone();
/// theirs.title = "Enhanced Title".to_string();
///
/// let result = semantic_merge(&base, &ours, &theirs).unwrap();
/// // Semantic merge may detect that both changes are just improvements
/// ```
pub fn semantic_merge(base: &Statute, ours: &Statute, theirs: &Statute) -> DiffResult<MergeResult> {
    // First, analyze the semantic differences
    let our_diff = crate::diff(base, ours)?;
    let their_diff = crate::diff(base, theirs)?;

    use crate::semantic::analyze_semantic_diff;
    let our_semantic = analyze_semantic_diff(&our_diff);
    let their_semantic = analyze_semantic_diff(&their_diff);

    // Check if changes are semantically compatible
    let both_meaning_preserving = our_semantic.semantic_impact.primarily_clarifying
        && their_semantic.semantic_impact.primarily_clarifying;

    let both_expand = our_semantic.semantic_impact.eligibility_broadened
        && their_semantic.semantic_impact.eligibility_broadened;

    let both_contract = our_semantic.semantic_impact.eligibility_narrowed
        && their_semantic.semantic_impact.eligibility_narrowed;

    // Choose strategy based on semantic analysis
    let strategy = if both_meaning_preserving {
        // Both are just clarifications - prefer union
        MergeStrategy::Union
    } else if both_expand || both_contract {
        // Both moving in the same direction - can combine
        MergeStrategy::Union
    } else if our_semantic.semantic_impact.intent_changed
        || their_semantic.semantic_impact.intent_changed
    {
        // Intent changes require manual resolution
        MergeStrategy::Strict
    } else {
        // Default to union for compatible changes
        MergeStrategy::Union
    };

    three_way_merge(base, ours, theirs, strategy)
}

/// Interactive merge mode that allows step-by-step conflict resolution.
///
/// This returns a series of conflicts with suggestions, allowing for
/// interactive resolution.
pub fn interactive_merge_start(
    base: &Statute,
    ours: &Statute,
    theirs: &Statute,
) -> DiffResult<InteractiveMerge> {
    let preview = preview_merge(base, ours, theirs)?;

    Ok(InteractiveMerge {
        base: base.clone(),
        ours: ours.clone(),
        theirs: theirs.clone(),
        conflicts: preview.predicted_conflicts,
        suggestions: preview.suggestions,
        resolutions: Vec::new(),
        current_index: 0,
    })
}

/// Interactive merge session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteractiveMerge {
    /// Base statute.
    pub base: Statute,
    /// Our version.
    pub ours: Statute,
    /// Their version.
    pub theirs: Statute,
    /// Conflicts to resolve.
    pub conflicts: Vec<MergeConflict>,
    /// Suggestions for each conflict.
    pub suggestions: Vec<(usize, Vec<ResolutionSuggestion>)>,
    /// User-chosen resolutions.
    pub resolutions: Vec<ConflictResolution>,
    /// Current conflict index.
    pub current_index: usize,
}

impl InteractiveMerge {
    /// Gets the current conflict to resolve.
    pub fn current_conflict(&self) -> Option<&MergeConflict> {
        self.conflicts.get(self.current_index)
    }

    /// Gets suggestions for the current conflict.
    pub fn current_suggestions(&self) -> Option<&Vec<ResolutionSuggestion>> {
        self.suggestions
            .iter()
            .find(|(idx, _)| *idx == self.current_index)
            .map(|(_, sugs)| sugs)
    }

    /// Resolves the current conflict with the given resolution.
    pub fn resolve_current(&mut self, resolution: ConflictResolution) {
        self.resolutions.push(resolution);
        self.current_index += 1;
    }

    /// Checks if all conflicts have been resolved.
    pub fn is_complete(&self) -> bool {
        self.current_index >= self.conflicts.len()
    }

    /// Completes the merge with the chosen resolutions. What did not conflict
    /// is merged as by [`three_way_merge`]; a conflict that was left
    /// [`ConflictResolution::Unresolved`] keeps ours.
    ///
    /// # Errors
    ///
    /// [`DiffError::InvalidComparison`] when a conflict has no resolution yet,
    /// when [`ConflictResolution::Combined`] was chosen for versions that have
    /// no combination, or when the conflicts of the session (it may have been
    /// stored by an older version) are not those of its statutes.
    pub fn finalize(&self) -> DiffResult<MergeResult> {
        if !self.is_complete() {
            return Err(DiffError::InvalidComparison(
                "Not all conflicts have been resolved".to_string(),
            ));
        }

        let mut resolutions = self.resolutions.iter();
        let mut choose = |kind: &ConflictType, can_combine: bool| {
            let resolution = resolutions.next().ok_or_else(changed_session)?;
            if matches!(resolution, ConflictResolution::Combined) && !can_combine {
                return Err(DiffError::InvalidComparison(format!(
                    "{kind:?}: the two versions cannot be combined, choose one of them"
                )));
            }
            Ok(resolution.clone())
        };
        let result = merge_with(Some(&self.base), &self.ours, &self.theirs, &mut choose)?;
        let same_conflicts = result.conflicts.len() == self.conflicts.len()
            && result
                .conflicts
                .iter()
                .zip(&self.conflicts)
                .all(|(a, b)| a.conflict_type == b.conflict_type);
        if !same_conflicts {
            return Err(changed_session());
        }
        Ok(result)
    }
}

fn changed_session() -> DiffError {
    DiffError::InvalidComparison(
        "The conflicts of this session are not those of its statutes; start the merge again"
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    fn base_statute() -> Statute {
        Statute::new(
            "test-statute",
            "Base Title",
            Effect::new(EffectType::Grant, "Base effect"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        })
    }

    #[test]
    fn test_no_conflict_both_unchanged() {
        let base = base_statute();
        let ours = base.clone();
        let theirs = base.clone();

        let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Union).unwrap();
        assert!(result.clean);
        assert!(result.conflicts.is_empty());
    }

    #[test]
    fn test_no_conflict_only_ours_changed() {
        let base = base_statute();
        let mut ours = base.clone();
        ours.title = "Our Title".to_string();
        let theirs = base.clone();

        let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Union).unwrap();
        assert!(result.clean);
        assert_eq!(result.statute.title, "Our Title");
    }

    #[test]
    fn test_no_conflict_only_theirs_changed() {
        let base = base_statute();
        let ours = base.clone();
        let mut theirs = base.clone();
        theirs.title = "Their Title".to_string();

        let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Union).unwrap();
        assert!(result.clean);
        assert_eq!(result.statute.title, "Their Title");
    }

    #[test]
    fn test_conflict_both_changed_title() {
        let base = base_statute();
        let mut ours = base.clone();
        ours.title = "Our Title".to_string();
        let mut theirs = base.clone();
        theirs.title = "Their Title".to_string();

        let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Ours).unwrap();
        assert!(!result.clean);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.statute.title, "Our Title");
    }

    #[test]
    fn test_merge_strategy_theirs() {
        let base = base_statute();
        let mut ours = base.clone();
        ours.title = "Our Title".to_string();
        let mut theirs = base.clone();
        theirs.title = "Their Title".to_string();

        let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Theirs).unwrap();
        assert!(!result.clean);
        assert_eq!(result.statute.title, "Their Title");
    }

    #[test]
    fn test_precondition_added_in_theirs() {
        let base = base_statute();
        let ours = base.clone();
        let mut theirs = base.clone();
        theirs.preconditions.push(Condition::Income {
            operator: ComparisonOp::LessOrEqual,
            value: 5000000,
        });

        let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Union).unwrap();
        assert!(result.clean);
        assert_eq!(result.statute.preconditions.len(), 2);
    }

    #[test]
    fn test_effect_conflict() {
        let base = base_statute();
        let mut ours = base.clone();
        ours.effect = Effect::new(EffectType::Revoke, "Our effect");
        let mut theirs = base.clone();
        theirs.effect = Effect::new(EffectType::Obligation, "Their effect");

        let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Ours).unwrap();
        assert!(!result.clean);
        assert_eq!(result.conflicts.len(), 1);
        assert!(matches!(
            result.conflicts[0].conflict_type,
            ConflictType::EffectConflict
        ));
    }

    #[test]
    fn test_discretion_union_merge() {
        let base = base_statute();
        let mut ours = base.clone();
        ours.discretion_logic = Some("Consider circumstance A".to_string());
        let mut theirs = base.clone();
        theirs.discretion_logic = Some("Consider circumstance B".to_string());

        let result = three_way_merge(&base, &ours, &theirs, MergeStrategy::Union).unwrap();
        assert!(!result.clean);
        let merged_discretion = result.statute.discretion_logic.unwrap();
        assert!(merged_discretion.contains("circumstance A"));
        assert!(merged_discretion.contains("circumstance B"));
    }

    #[test]
    fn test_auto_merge() {
        let mut ours = base_statute();
        ours.title = "Our Title".to_string();
        let mut theirs = base_statute();
        theirs.preconditions.push(Condition::Income {
            operator: ComparisonOp::LessOrEqual,
            value: 5000000,
        });

        let result = auto_merge(&ours, &theirs, MergeStrategy::Union).unwrap();
        assert_eq!(result.statute.title, "Our Title");
        assert_eq!(result.statute.preconditions.len(), 2);
    }
}
