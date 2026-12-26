//! Compliance-focused diffing for regulatory and policy analysis.
//!
//! Breaking changes and backward compatibility of a diff. Whether a change of a
//! requirement shuts somebody out is decided as [`crate::semantic`] decides it,
//! on the values read back from the change; a change that cannot be decided is
//! reported as possibly breaking, never as compatible. Regulatory frameworks
//! are only those the caller describes with [`FrameworkRule`]s.
//!
//! # Examples
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType};
//! use legalis_diff::{diff, compliance};
//!
//! let old = Statute::new("reg-123", "Regulation", Effect::new(EffectType::Grant, "Permission"));
//! let mut new = old.clone();
//! new.effect = Effect::new(EffectType::Revoke, "Revoke permission");
//!
//! let diff_result = diff(&old, &new).unwrap();
//! let compliance_analysis = compliance::analyze_regulatory_impact(&diff_result);
//!
//! assert!(compliance_analysis.has_breaking_changes);
//! ```

use crate::fields::{EFFECTIVE_DATE, MetadataField, metadata_field};
use crate::semantic::{EligibilityChange, direction_of};
use crate::{Change, ChangeTarget, ChangeType, Severity, StatuteDiff, debug_text};
use chrono::{DateTime, Utc};
use legalis_core::{Effect, EffectType};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Regulatory impact analysis results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegulatoryImpactAnalysis {
    /// Statute ID.
    pub statute_id: String,
    /// Whether this change introduces breaking changes.
    pub has_breaking_changes: bool,
    /// Breaking change details.
    pub breaking_changes: Vec<BreakingChange>,
    /// Backward compatibility score (0.0 to 1.0).
    pub backward_compatibility_score: f64,
    /// Compliance gaps introduced.
    pub compliance_gaps: Vec<ComplianceGap>,
    /// Required migration steps.
    pub migration_steps: Vec<String>,
    /// Risk level.
    pub risk_level: RiskLevel,
    /// Regulatory framework impacts.
    pub framework_impacts: Vec<FrameworkImpact>,
}

/// A breaking change in a statute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakingChange {
    /// Type of breaking change.
    pub change_type: BreakingChangeType,
    /// Description of the change.
    pub description: String,
    /// What was changed.
    pub target: ChangeTarget,
    /// Impact severity (0-10).
    pub severity: u8,
    /// Entities affected.
    pub affected_entities: Vec<String>,
    /// Mitigation strategies.
    pub mitigation_strategies: Vec<String>,
}

/// Type of breaking change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BreakingChangeType {
    /// Eligibility criteria tightened.
    EligibilityTightened,
    /// Benefits or rights reduced.
    BenefitsReduced,
    /// New obligations added.
    ObligationsAdded,
    /// Effect fundamentally changed.
    EffectChanged,
    /// Discretion requirements changed.
    DiscretionChanged,
    /// Deadlines or timeframes changed.
    TimeframeChanged,
}

/// Risk level assessment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RiskLevel {
    /// Low risk to compliance.
    Low,
    /// Medium risk.
    Medium,
    /// High risk.
    High,
    /// Critical risk requiring immediate attention.
    Critical,
}

/// A compliance gap introduced by changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceGap {
    /// Gap description.
    pub description: String,
    /// Regulatory framework affected.
    pub framework: String,
    /// Severity of the gap.
    pub severity: RiskLevel,
    /// Remediation steps.
    pub remediation: Vec<String>,
}

/// Impact on a regulatory framework.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameworkImpact {
    /// Framework name (e.g., "GDPR", "HIPAA", "SOX").
    pub framework: String,
    /// Specific requirements affected.
    pub affected_requirements: Vec<String>,
    /// Impact description.
    pub impact_description: String,
    /// Compliance status after change.
    pub compliance_status: ComplianceStatus,
}

/// Compliance status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComplianceStatus {
    /// Fully compliant.
    Compliant,
    /// Partially compliant.
    PartiallyCompliant,
    /// Non-compliant.
    NonCompliant,
    /// Unknown compliance status.
    Unknown,
}

/// Backward compatibility analysis results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackwardCompatibilityAnalysis {
    /// Statute ID.
    pub statute_id: String,
    /// Whether backward compatible.
    pub is_backward_compatible: bool,
    /// Compatibility score (0.0 to 1.0).
    pub compatibility_score: f64,
    /// Incompatible changes.
    pub incompatible_changes: Vec<IncompatibleChange>,
    /// Deprecation notices.
    pub deprecations: Vec<Deprecation>,
    /// Version compatibility matrix.
    pub version_compatibility: HashMap<String, bool>,
}

/// An incompatible change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncompatibleChange {
    /// Change description.
    pub description: String,
    /// What changed.
    pub target: ChangeTarget,
    /// Why it's incompatible.
    pub incompatibility_reason: String,
    /// Workaround or migration path.
    pub workaround: Option<String>,
}

/// A deprecation notice.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deprecation {
    /// What is being deprecated.
    pub deprecated_item: String,
    /// Replacement (if any).
    pub replacement: Option<String>,
    /// Deprecation effective date.
    pub effective_date: Option<DateTime<Utc>>,
    /// Removal date (if planned).
    pub removal_date: Option<DateTime<Utc>>,
    /// Deprecation reason.
    pub reason: String,
}

/// Enforcement date tracking.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnforcementSchedule {
    /// Statute ID.
    pub statute_id: String,
    /// Enactment date.
    pub enactment_date: Option<DateTime<Utc>>,
    /// Effective date.
    pub effective_date: Option<DateTime<Utc>>,
    /// Enforcement date.
    pub enforcement_date: Option<DateTime<Utc>>,
    /// Grace period end date.
    pub grace_period_end: Option<DateTime<Utc>>,
    /// Sunset/expiration date.
    pub sunset_date: Option<DateTime<Utc>>,
    /// Phase-in schedule.
    pub phases: Vec<EnforcementPhase>,
}

/// A phase in enforcement schedule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnforcementPhase {
    /// Phase name/description.
    pub name: String,
    /// Start date.
    pub start_date: DateTime<Utc>,
    /// End date (optional).
    pub end_date: Option<DateTime<Utc>>,
    /// What applies in this phase.
    pub requirements: Vec<String>,
}

/// Which changes concern a requirement of a regulatory framework.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameworkRule {
    /// The framework, such as "GDPR".
    pub framework: String,
    /// The requirement of the framework.
    pub requirement: String,
    /// A change concerns the requirement when its description, target or
    /// values contain one of these words or phrases (capitals apart).
    pub keywords: Vec<String>,
}

impl FrameworkRule {
    fn concerns(&self, change: &Change) -> bool {
        let text = [
            Some(change.description.as_str()),
            change.old_value.as_deref(),
            change.new_value.as_deref(),
        ]
        .into_iter()
        .flatten()
        .chain(std::iter::once(change.target.to_string().as_str()))
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
        self.keywords
            .iter()
            .any(|word| !word.is_empty() && text.contains(&word.to_lowercase()))
    }
}

/// Analyzes regulatory impact of a diff. No framework is configured, so
/// `framework_impacts` is empty; see [`analyze_regulatory_impact_with`].
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, compliance::analyze_regulatory_impact};
///
/// let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let mut new = old.clone();
/// new.effect = Effect::new(EffectType::Revoke, "Revoke");
///
/// let diff_result = diff(&old, &new).unwrap();
/// let analysis = analyze_regulatory_impact(&diff_result);
///
/// assert!(analysis.has_breaking_changes);
/// ```
pub fn analyze_regulatory_impact(diff: &StatuteDiff) -> RegulatoryImpactAnalysis {
    analyze_regulatory_impact_with(diff, &[])
}

/// [`analyze_regulatory_impact`] with the requirements of regulatory
/// frameworks: every rule that a change concerns is listed in
/// `framework_impacts` with the status [`ComplianceStatus::Unknown`], because a
/// diff cannot tell whether the statute still complies.
pub fn analyze_regulatory_impact_with(
    diff: &StatuteDiff,
    rules: &[FrameworkRule],
) -> RegulatoryImpactAnalysis {
    let breaking_changes: Vec<BreakingChange> = diff
        .changes
        .iter()
        .filter_map(classify_breaking_change)
        .collect();
    let mut compliance_gaps = Vec::new();
    let mut migration_steps = Vec::new();

    let backward_compatibility_score = calculate_compatibility_score(diff, &breaking_changes);
    let risk_level = determine_risk_level(diff, &breaking_changes);

    if !breaking_changes.is_empty() {
        migration_steps.push("Review all affected use cases and dependencies".to_string());
        migration_steps.push("Update documentation and procedures".to_string());
        migration_steps.push("Notify all stakeholders of changes".to_string());

        if diff.impact.affects_eligibility {
            migration_steps.push("Re-evaluate eligibility for all existing cases".to_string());
        }

        if diff.impact.affects_outcome {
            migration_steps.push("Update expected outcomes in systems and processes".to_string());
        }
    }

    if risk_level >= RiskLevel::High {
        compliance_gaps.push(ComplianceGap {
            description: "High-risk changes require compliance review".to_string(),
            framework: "General".to_string(),
            severity: risk_level,
            remediation: vec![
                "Conduct compliance impact assessment".to_string(),
                "Obtain legal review".to_string(),
            ],
        });
    }

    let framework_impacts = rules
        .iter()
        .filter_map(|rule| {
            let concerned: Vec<&str> = diff
                .changes
                .iter()
                .filter(|change| rule.concerns(change))
                .map(|change| change.description.as_str())
                .collect();
            (!concerned.is_empty()).then(|| FrameworkImpact {
                framework: rule.framework.clone(),
                affected_requirements: vec![rule.requirement.clone()],
                impact_description: concerned.join("; "),
                compliance_status: ComplianceStatus::Unknown,
            })
        })
        .collect();

    RegulatoryImpactAnalysis {
        statute_id: diff.statute_id.clone(),
        has_breaking_changes: !breaking_changes.is_empty(),
        breaking_changes,
        backward_compatibility_score,
        compliance_gaps,
        migration_steps,
        risk_level,
        framework_impacts,
    }
}

/// Analyzes backward compatibility.
///
/// The incompatible changes are the breaking ones of
/// [`analyze_regulatory_impact`]; the score is 1 less 0.2 for each. Whatever a
/// change takes away is listed as deprecated: every removed element or value,
/// and every replaced precondition, exception or effect. When
/// the diff states two versions, `version_compatibility` says for each version
/// whether what was decided under it still holds under the new one.
pub fn analyze_backward_compatibility(diff: &StatuteDiff) -> BackwardCompatibilityAnalysis {
    let incompatible_changes: Vec<IncompatibleChange> = diff
        .changes
        .iter()
        .filter_map(classify_breaking_change)
        .map(|breaking| IncompatibleChange {
            description: breaking.description,
            target: breaking.target,
            incompatibility_reason: format!(
                "{:?} affects {}",
                breaking.change_type,
                breaking.affected_entities.join("; ")
            ),
            workaround: breaking.mitigation_strategies.first().cloned(),
        })
        .collect();

    let effective_date = diff
        .changes
        .iter()
        .find(|c| metadata_key(c) == Some(EFFECTIVE_DATE))
        .and_then(|c| c.new_value.as_ref()?.parse::<chrono::NaiveDate>().ok())
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc());
    let deprecations = diff
        .changes
        .iter()
        .filter(|change| {
            change.change_type == ChangeType::Removed
                || (change.change_type == ChangeType::Modified
                    && (matches!(
                        change.target,
                        ChangeTarget::Precondition { .. } | ChangeTarget::Effect
                    ) || metadata_field(&change.target) == Some(MetadataField::Exception)))
        })
        .filter_map(|change| {
            Some(Deprecation {
                deprecated_item: format!("{}: {}", change.target, change.old_value.as_ref()?),
                replacement: change.new_value.clone(),
                effective_date,
                removal_date: None,
                reason: change.description.clone(),
            })
        })
        .collect();

    let is_backward_compatible = incompatible_changes.is_empty();
    let mut version_compatibility = HashMap::new();
    if let Some(info) = &diff.version_info {
        if let Some(old) = info.old_version {
            version_compatibility.insert(old.to_string(), is_backward_compatible);
        }
        if let Some(new) = info.new_version {
            version_compatibility.insert(new.to_string(), true);
        }
    }

    BackwardCompatibilityAnalysis {
        statute_id: diff.statute_id.clone(),
        is_backward_compatible,
        compatibility_score: 1.0 - (incompatible_changes.len() as f64 * 0.2).min(1.0),
        incompatible_changes,
        deprecations,
        version_compatibility,
    }
}

fn metadata_key(change: &Change) -> Option<&str> {
    match &change.target {
        ChangeTarget::Metadata { key } => Some(key),
        _ => None,
    }
}

/// How a change shuts somebody out, if it does.
struct Restriction {
    /// Who is concerned.
    affected: String,
    /// Whether this was decided; otherwise it may only be so.
    decided: bool,
}

/// Whether a change of a precondition or an exception narrows whom the statute
/// applies to.
fn requirement_restriction(change: &Change) -> Option<Restriction> {
    let decided = |affected: String| {
        Some(Restriction {
            affected,
            decided: true,
        })
    };
    match (change.change_type, direction_of(change)) {
        (ChangeType::Reordered, _) | (_, EligibilityChange::Unchanged) => None,
        (_, EligibilityChange::Broadened { .. }) => None,
        (_, EligibilityChange::Narrowed { example }) => decided(example),
        (_, EligibilityChange::Shifted { lost, .. }) => decided(lost),
        // One more demand cannot let anybody in, one less cannot keep anybody
        // out.
        (ChangeType::Added, _) => decided("those who do not meet the new demand".to_string()),
        (ChangeType::Removed, _) => None,
        (_, EligibilityChange::Undecided { reason }) => Some(Restriction {
            affected: format!("possibly some covered before (not decided: {reason})"),
            decided: false,
        }),
    }
}

/// Whether a change of dates, jurisdiction or entity types narrows where the
/// statute applies.
fn reach_restriction(change: &Change) -> Option<(BreakingChangeType, String)> {
    let key = metadata_key(change)?;
    let date = |text: &Option<String>| text.as_ref()?.parse::<chrono::NaiveDate>().ok();
    let (before, after) = (&change.old_value, &change.new_value);
    let timeframe = |what: String| Some((BreakingChangeType::TimeframeChanged, what));
    let eligibility = |what: String| Some((BreakingChangeType::EligibilityTightened, what));
    match metadata_field(&change.target)? {
        MetadataField::ValidityPeriod => {
            let narrowed = match (date(before), date(after)) {
                (_, None) => after.is_some(),
                (None, Some(_)) => true,
                (Some(a), Some(b)) if key == EFFECTIVE_DATE => b > a,
                (Some(a), Some(b)) => b < a,
            };
            narrowed
                .then(|| {
                    format!(
                        "cases dated outside the new period ({} now {})",
                        key,
                        after.as_deref().unwrap_or("none")
                    )
                })
                .and_then(timeframe)
        }
        MetadataField::Jurisdiction => after.as_ref().and_then(|now| {
            eligibility(format!(
                "cases outside {now} (before: {})",
                before.as_deref().unwrap_or("any")
            ))
        }),
        MetadataField::AppliesTo => {
            let list = |text: &Option<String>| match text {
                Some(text) => debug_text::read::<Vec<String>>(text),
                None => Some(Vec::new()),
            };
            match (list(before), list(after)) {
                // An empty list is no restriction.
                (Some(_), Some(now)) if now.is_empty() => None,
                (Some(old), Some(now)) => {
                    let lost: Vec<&String> =
                        old.iter().filter(|kind| !now.contains(kind)).collect();
                    if old.is_empty() {
                        eligibility(format!("entities other than {}", now.join(", ")))
                    } else if lost.is_empty() {
                        None
                    } else {
                        let lost: Vec<&str> = lost.iter().map(|s| s.as_str()).collect();
                        eligibility(format!("entities of the kinds {}", lost.join(", ")))
                    }
                }
                _ => eligibility("entity types that could not be read".to_string()),
            }
        }
        _ => None,
    }
}

/// The kind of a change of the effect.
fn effect_change_type(change: &Change) -> BreakingChangeType {
    let read = |text: &Option<String>| debug_text::read::<Effect>(text.as_ref()?);
    let (Some(old), Some(new)) = (read(&change.old_value), read(&change.new_value)) else {
        return BreakingChangeType::EffectChanged;
    };
    if old.effect_type == new.effect_type {
        BreakingChangeType::EffectChanged
    } else if new.effect_type == EffectType::Obligation {
        BreakingChangeType::ObligationsAdded
    } else if old.effect_type == EffectType::Grant
        && matches!(
            new.effect_type,
            EffectType::Revoke | EffectType::Prohibition
        )
    {
        BreakingChangeType::BenefitsReduced
    } else {
        BreakingChangeType::EffectChanged
    }
}

/// Classifies a change as breaking or not.
pub(crate) fn classify_breaking_change(change: &Change) -> Option<BreakingChange> {
    let everyone = || "everyone the statute applies to".to_string();
    let is_exception = metadata_field(&change.target) == Some(MetadataField::Exception);
    let (change_type, severity, affected, decided) = match &change.target {
        ChangeTarget::Precondition { .. } => {
            let restriction = requirement_restriction(change)?;
            (
                BreakingChangeType::EligibilityTightened,
                8,
                restriction.affected,
                restriction.decided,
            )
        }
        ChangeTarget::Metadata { .. } if is_exception => {
            let restriction = requirement_restriction(change)?;
            (
                BreakingChangeType::EligibilityTightened,
                8,
                restriction.affected,
                restriction.decided,
            )
        }
        ChangeTarget::Metadata { .. } => {
            let (change_type, affected) = reach_restriction(change)?;
            (change_type, 7, affected, true)
        }
        ChangeTarget::Effect => (effect_change_type(change), 9, everyone(), true),
        ChangeTarget::DiscretionLogic => {
            (BreakingChangeType::DiscretionChanged, 7, everyone(), true)
        }
        ChangeTarget::Title => return None,
    };
    let (severity, description) = if decided {
        (severity, change.description.clone())
    } else {
        (6, format!("Possibly breaking: {}", change.description))
    };
    Some(BreakingChange {
        change_type,
        description,
        target: change.target.clone(),
        severity,
        affected_entities: vec![affected],
        mitigation_strategies: vec![
            "Grandfathering existing cases".to_string(),
            "Phased implementation".to_string(),
        ],
    })
}

/// Calculates backward compatibility score: the mean of the share of changes
/// that are not breaking and of how far the breaking ones are from severity 10.
fn calculate_compatibility_score(diff: &StatuteDiff, breaking_changes: &[BreakingChange]) -> f64 {
    if breaking_changes.is_empty() {
        return 1.0;
    }

    let total_changes = diff.changes.len() as f64;
    let breaking_count = breaking_changes.len() as f64;
    let base_score = 1.0 - (breaking_count / total_changes).min(1.0);
    let avg_severity = breaking_changes
        .iter()
        .map(|bc| bc.severity as f64)
        .sum::<f64>()
        / breaking_changes.len() as f64;
    let severity_factor = 1.0 - (avg_severity / 10.0);

    (base_score + severity_factor) / 2.0
}

/// Determines overall risk level.
fn determine_risk_level(diff: &StatuteDiff, breaking_changes: &[BreakingChange]) -> RiskLevel {
    if breaking_changes.is_empty() {
        match diff.impact.severity {
            Severity::None | Severity::Minor => RiskLevel::Low,
            Severity::Moderate => RiskLevel::Medium,
            Severity::Major | Severity::Breaking => RiskLevel::High,
        }
    } else {
        let max_severity = breaking_changes
            .iter()
            .map(|bc| bc.severity)
            .max()
            .unwrap_or(0);

        match max_severity {
            0..=3 => RiskLevel::Low,
            4..=6 => RiskLevel::Medium,
            7..=8 => RiskLevel::High,
            _ => RiskLevel::Critical,
        }
    }
}

/// Detects if a change requires compliance review.
pub fn requires_compliance_review(diff: &StatuteDiff) -> bool {
    diff.impact.severity >= Severity::Major
        || diff.impact.affects_outcome
        || diff.impact.affects_eligibility
}

/// Generates a compliance checklist for a diff.
pub fn generate_compliance_checklist(diff: &StatuteDiff) -> Vec<String> {
    let mut checklist = Vec::new();

    checklist.push("Review change documentation".to_string());

    if diff.impact.affects_eligibility {
        checklist.push("Verify eligibility criteria meet regulatory requirements".to_string());
        checklist.push("Check for discrimination or fairness issues".to_string());
    }

    if diff.impact.affects_outcome {
        checklist.push("Ensure outcomes comply with applicable regulations".to_string());
        checklist.push("Verify benefits/obligations are legally valid".to_string());
    }

    if diff.impact.discretion_changed {
        checklist.push("Review discretion guidelines for legal compliance".to_string());
        checklist.push("Ensure discretion criteria are objective and documented".to_string());
    }

    if diff.impact.severity >= Severity::Major {
        checklist.push("Obtain legal counsel review".to_string());
        checklist.push("Document justification for changes".to_string());
        checklist.push("Prepare stakeholder notifications".to_string());
    }

    checklist
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

    #[test]
    fn test_analyze_regulatory_impact_no_changes() {
        let statute = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Benefit"));
        let diff_result = diff(&statute, &statute).unwrap();
        let analysis = analyze_regulatory_impact(&diff_result);

        assert!(!analysis.has_breaking_changes);
        assert_eq!(analysis.backward_compatibility_score, 1.0);
        assert_eq!(analysis.risk_level, RiskLevel::Low);
    }

    #[test]
    fn test_analyze_regulatory_impact_effect_change() {
        let old = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Benefit"));
        let mut new = old.clone();
        new.effect = Effect::new(EffectType::Revoke, "Revoke benefit");

        let diff_result = diff(&old, &new).unwrap();
        let analysis = analyze_regulatory_impact(&diff_result);

        assert!(analysis.has_breaking_changes);
        assert!(analysis.risk_level >= RiskLevel::High);
    }

    #[test]
    fn test_analyze_backward_compatibility() {
        let old = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Benefit"));
        let mut new = old.clone();
        new.effect = Effect::new(EffectType::Revoke, "Revoke");

        let diff_result = diff(&old, &new).unwrap();
        let analysis = analyze_backward_compatibility(&diff_result);

        assert!(!analysis.is_backward_compatible);
        assert!(analysis.compatibility_score < 1.0);
    }

    #[test]
    fn reach_rules_and_frameworks_are_read_from_the_changes() {
        let old = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Benefit"));
        let mut new = old.clone();
        new.version = 2;
        new.jurisdiction = Some("JP".to_string());
        new.applies_to = vec!["natural person".to_string()];
        new.temporal_validity.expiry_date = chrono::NaiveDate::from_ymd_opt(2030, 1, 1);
        let diff_result = diff(&old, &new).unwrap();
        let rules = [
            FrameworkRule {
                framework: "Local".to_string(),
                requirement: "territory".to_string(),
                keywords: vec!["jurisdiction".to_string()],
            },
            FrameworkRule {
                framework: "Other".to_string(),
                requirement: "none".to_string(),
                keywords: vec!["biometric".to_string()],
            },
        ];
        let analysis = analyze_regulatory_impact_with(&diff_result, &rules);
        assert_eq!(analysis.breaking_changes.len(), 3);
        assert_eq!(analysis.framework_impacts.len(), 1);
        assert_eq!(
            analysis.framework_impacts[0].compliance_status,
            ComplianceStatus::Unknown
        );
        let compatibility = analyze_backward_compatibility(&diff_result);
        assert_eq!(compatibility.version_compatibility.get("1"), Some(&false));
        let back = diff(&new, &old).unwrap();
        assert!(analyze_regulatory_impact(&back).breaking_changes.is_empty());
    }

    #[test]
    fn an_undecidable_change_is_not_called_compatible() {
        let custom = |text: &str| Condition::Custom {
            description: text.to_string(),
        };
        let old = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Benefit"))
            .with_precondition(custom("is deserving"));
        let mut new = old.clone();
        new.preconditions = vec![custom("is very deserving")];
        let analysis = analyze_backward_compatibility(&diff(&old, &new).unwrap());
        assert!(!analysis.is_backward_compatible);
        assert!(
            analysis.incompatible_changes[0]
                .description
                .starts_with("Possibly")
        );
    }

    #[test]
    fn test_requires_compliance_review() {
        let old = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Benefit"));
        let mut new = old.clone();
        new.effect = Effect::new(EffectType::Revoke, "Revoke");

        let diff_result = diff(&old, &new).unwrap();
        assert!(requires_compliance_review(&diff_result));
    }

    #[test]
    fn test_generate_compliance_checklist() {
        let old = Statute::new("test", "Test", Effect::new(EffectType::Grant, "Benefit"))
            .with_precondition(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            });

        let mut new = old.clone();
        new.preconditions.push(Condition::Income {
            operator: ComparisonOp::LessOrEqual,
            value: 50000,
        });

        let diff_result = diff(&old, &new).unwrap();
        let checklist = generate_compliance_checklist(&diff_result);

        assert!(!checklist.is_empty());
        assert!(checklist.iter().any(|item| item.contains("eligibility")));
    }

    #[test]
    fn test_risk_levels() {
        assert!(RiskLevel::Critical > RiskLevel::High);
        assert!(RiskLevel::High > RiskLevel::Medium);
        assert!(RiskLevel::Medium > RiskLevel::Low);
    }
}
