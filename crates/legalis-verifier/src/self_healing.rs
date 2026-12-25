//! Self-Healing Legal Systems Module
//!
//! This module provides conflict resolution suggestions that are checked before they are offered,
//! self-correcting statute edits that are checked before they are applied, violation prediction
//! from recorded history, compliance strategies computed from recorded events, and statute
//! optimization proposals. Every number it reports is measured or derived from the statutes and
//! the recorded history; what needs a price or an assumption is configured by the caller (see
//! [`ResolutionCostModel`], [`ComplianceCostModel`]) and absent otherwise.
//!
//! # Examples
//!
//! ```
//! use legalis_verifier::self_healing::*;
//! use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
//!
//! let config = SelfHealingConfig::default();
//! let suggester = ConflictResolutionSuggester::new(config);
//!
//! // A right to vote at 18 and its revocation from 21: they conflict for
//! // everyone aged 21 or more.
//! let statutes = vec![
//!     Statute::new("LAW-001", "Voting", Effect::new(EffectType::Grant, "Voting"))
//!         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
//!     Statute::new("LAW-002", "No voting", Effect::new(EffectType::Revoke, "Voting"))
//!         .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21)),
//! ];
//!
//! let analysis = suggester.analyze(&statutes);
//! assert_eq!(analysis.conflicts.len(), 1);
//! assert_eq!(analysis.conflicts[0].overlap, ConflictOverlap::SecondWithinFirst);
//! assert!(!analysis.suggestions.is_empty());
//! ```

use serde::{Deserialize, Serialize};

mod common;
mod corrector;
mod optimizer;
mod predictor;
mod resolution;
mod statute_optimizer;
mod suggester;
#[cfg(test)]
mod tests;

pub use corrector::{
    CorrectionEdit, CorrectionImpact, CorrectionProposal, CorrectionType, StatuteCorrector,
};
pub use optimizer::{
    AdaptiveRule, ComplianceCostModel, ComplianceEvent, ComplianceOptimizer, ComplianceStrategy,
    CostBenefitAnalysis, MonitoringPlan, RiskMitigation,
};
pub use predictor::{
    HistoricalViolation, PreventiveAction, ViolationPrediction, ViolationPredictor, ViolationType,
};
pub use resolution::{
    ChangeType, ProposedChange, ResolutionStrategy, ResolutionSuggestion, TradeOffAnalysis,
};
pub use statute_optimizer::{
    MAX_SIMPLIFIED_NODES, OptimizationProposal, OptimizationType, StatuteOptimizer,
};
pub use suggester::{
    ConflictAnalysis, ConflictOverlap, ConflictResolutionSuggester, DetectedConflict,
    ResolutionCostModel, UndecidedConflict,
};

/// Configuration for self-healing legal systems
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfHealingConfig {
    /// Enable resolution suggestions (their confidence is learned from the
    /// outcomes recorded with the suggester; there is no trained model)
    pub enable_ml_suggestions: bool,
    /// Minimum confidence threshold for suggestions (0.0-1.0)
    pub min_confidence_threshold: f64,
    /// Maximum number of resolution options to generate
    pub max_resolution_options: usize,
    /// Enable automated correction proposals
    pub enable_auto_correction: bool,
    /// Enable predictive violation prevention
    pub enable_violation_prediction: bool,
    /// Historical data window for learning (days)
    pub historical_window_days: usize,
    /// Enable adaptive compliance strategies
    pub enable_adaptive_compliance: bool,
    /// Enable statute optimization
    pub enable_statute_optimization: bool,
    /// Complexity reduction threshold (0.0-1.0)
    pub complexity_threshold: f64,
}

impl Default for SelfHealingConfig {
    fn default() -> Self {
        Self {
            enable_ml_suggestions: true,
            min_confidence_threshold: 0.6,
            max_resolution_options: 5,
            enable_auto_correction: true,
            enable_violation_prediction: true,
            historical_window_days: 365,
            enable_adaptive_compliance: true,
            enable_statute_optimization: true,
            complexity_threshold: 0.7,
        }
    }
}
