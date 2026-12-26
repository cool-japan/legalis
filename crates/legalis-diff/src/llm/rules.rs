//! Descriptions of a diff by fixed rules, without a language model.
//!
//! They say what [`crate::semantic`] found, in a few fixed sentences. The same
//! diff always gives the same text. They know nothing about why a change was
//! made.

use super::ImpactPrediction;
use crate::semantic::{SemanticChangeType, analyze_semantic_diff};
use crate::{ChangeType, Severity, StatuteDiff};

pub(super) const NO_CHANGES: &str = "No changes detected between the two versions.";

/// What changed: how many elements, and one sentence for each.
///
/// # Examples
///
/// ```
/// use legalis_core::{ComparisonOp, Condition, Effect, Statute};
/// use legalis_diff::{diff, llm::rules};
///
/// let from = |age| {
///     Statute::new("law", "Law", Effect::grant("Pension"))
///         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, age))
/// };
/// let changes = diff(&from(65), &from(60))?;
/// assert!(rules::explanation(&changes).contains("Precondition relaxed"));
/// assert_eq!(rules::direction(&changes), "The changes widen eligibility.");
/// # Ok::<(), legalis_diff::DiffError>(())
/// ```
#[must_use]
pub fn explanation(diff: &StatuteDiff) -> String {
    if diff.changes.is_empty() {
        return NO_CHANGES.to_string();
    }
    let mut parts = vec![format!(
        "The two versions of statute '{}' differ in {} element(s).",
        diff.statute_id,
        diff.changes.len()
    )];
    for (kind, text) in [
        (ChangeType::Added, "added"),
        (ChangeType::Removed, "removed"),
        (ChangeType::Modified, "modified"),
        (ChangeType::Reordered, "reordered"),
    ] {
        let count = diff
            .changes
            .iter()
            .filter(|c| c.change_type == kind)
            .count();
        if count > 0 {
            parts.push(format!("{count} {text}."));
        }
    }
    for change in analyze_semantic_diff(diff).semantic_changes {
        parts.push(format!("{}.", change.explanation.trim_end_matches('.')));
    }
    parts.join(" ")
}

/// Which way the changes go: wider or narrower eligibility, another meaning, or
/// the same. This is what they do, not what somebody intended.
#[must_use]
pub fn direction(diff: &StatuteDiff) -> String {
    let analysis = analyze_semantic_diff(diff);
    let has = |kind: SemanticChangeType| {
        let mut changes = analysis.semantic_changes.iter();
        changes.any(|change| change.semantic_type == kind)
    };
    let wider = has(SemanticChangeType::ScopeExpansion);
    let narrower = has(SemanticChangeType::ScopeReduction);
    let text = if diff.changes.is_empty() {
        "No changes detected."
    } else if has(SemanticChangeType::IntentChange) {
        "The changes alter what the statute provides or whom it is for."
    } else if wider && narrower {
        "Some changes widen eligibility and others narrow it."
    } else if wider {
        "The changes widen eligibility."
    } else if narrower {
        "The changes narrow eligibility."
    } else {
        "The changes concern wording or administration."
    };
    text.to_string()
}

/// The categories of the impact assessment of the diff.
#[must_use]
pub fn categories(diff: &StatuteDiff) -> Vec<String> {
    let mut categories = Vec::new();
    if diff.impact.affects_eligibility {
        categories.push("Eligibility Change");
    }
    if diff.impact.affects_outcome {
        categories.push("Outcome Change");
    }
    if diff.impact.discretion_changed {
        categories.push("Discretion Change");
    }
    categories.push(match diff.impact.severity {
        Severity::Breaking => "Breaking Change",
        Severity::Major => "Major Change",
        Severity::Moderate => "Moderate Change",
        Severity::Minor => "Minor Change",
        Severity::None => "No Impact",
    });
    categories.into_iter().map(str::to_string).collect()
}

/// The severity of the diff on a scale, and what it calls for.
///
/// `severity_score` places the five severities at 0, 0.2, 0.5, 0.8 and 1.
/// `affected_users` is "unknown", since a diff does not say how many people
/// are affected ([`crate::semantic::measure_population_change`] counts them in
/// a population). `confidence` is 0.0: none was measured.
#[must_use]
pub fn impact(diff: &StatuteDiff) -> ImpactPrediction {
    let (severity_score, migration_difficulty) = match diff.impact.severity {
        Severity::Breaking => (1.0, "high"),
        Severity::Major => (0.8, "high"),
        Severity::Moderate => (0.5, "medium"),
        Severity::Minor => (0.2, "low"),
        Severity::None => (0.0, "low"),
    };
    let mut recommendations = Vec::new();
    if diff.impact.affects_eligibility {
        recommendations.push("Review the impact on current beneficiaries before deploying.");
    }
    if diff.impact.affects_outcome {
        recommendations.push("Communicate outcome changes to all stakeholders.");
    }
    if diff.impact.severity >= Severity::Major {
        recommendations.push("Consider a gradual rollout strategy.");
        recommendations.push("Prepare migration documentation.");
    }
    ImpactPrediction {
        severity_score,
        affected_users: "unknown".to_string(),
        migration_difficulty: migration_difficulty.to_string(),
        confidence: 0.0,
        recommendations: recommendations.into_iter().map(str::to_string).collect(),
    }
}
