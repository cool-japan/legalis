//! The vocabulary of conflict resolution: strategies, suggestions, proposed
//! changes and trade-off analyses.

use serde::{Deserialize, Serialize};

/// Strategy for resolving conflicts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResolutionStrategy {
    /// Harmonize conflicting statutes to create unified rule
    Harmonize,
    /// Repeal one or more conflicting statutes
    Repeal,
    /// Clarify language to remove ambiguity
    Clarify,
    /// Establish clear priority order
    Prioritize,
    /// Create exception for specific cases
    CreateException,
    /// Defer to higher authority
    DeferToAuthority,
}

impl std::fmt::Display for ResolutionStrategy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResolutionStrategy::Harmonize => write!(f, "Harmonize"),
            ResolutionStrategy::Repeal => write!(f, "Repeal"),
            ResolutionStrategy::Clarify => write!(f, "Clarify"),
            ResolutionStrategy::Prioritize => write!(f, "Prioritize"),
            ResolutionStrategy::CreateException => write!(f, "CreateException"),
            ResolutionStrategy::DeferToAuthority => write!(f, "DeferToAuthority"),
        }
    }
}

/// Resolution suggestion with confidence score
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolutionSuggestion {
    /// Suggestion ID
    pub id: String,
    /// Strategy to use
    pub strategy: ResolutionStrategy,
    /// Confidence score (0.0-1.0)
    pub confidence: f64,
    /// Detailed description
    pub description: String,
    /// Affected statute IDs
    pub affected_statutes: Vec<String>,
    /// Proposed changes
    pub proposed_changes: Vec<ProposedChange>,
    /// Trade-off analysis
    pub trade_offs: TradeOffAnalysis,
    /// Estimated implementation effort in hours: the number of proposed
    /// edits times the hours per edit of the
    /// [`ResolutionCostModel`](super::ResolutionCostModel) the suggester was
    /// given. `0.0` when no cost model was configured: there is no built-in
    /// guess.
    pub estimated_effort: f64,
    /// Risk level (0-100): the percentage of the statutes examined together
    /// that refer to a statute this suggestion modifies (through a
    /// `statute:<id>` condition or `derives_from`); `0` for a suggestion
    /// that modifies nothing.
    pub risk_level: u8,
}

impl ResolutionSuggestion {
    /// Create a new resolution suggestion
    pub fn new(
        strategy: ResolutionStrategy,
        confidence: f64,
        description: String,
        affected_statutes: Vec<String>,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            strategy,
            confidence,
            description,
            affected_statutes,
            proposed_changes: Vec::new(),
            trade_offs: TradeOffAnalysis::default(),
            estimated_effort: 0.0,
            risk_level: 0,
        }
    }

    /// Add proposed change
    pub fn add_change(&mut self, change: ProposedChange) {
        self.proposed_changes.push(change);
    }

    /// Set trade-off analysis
    pub fn with_trade_offs(mut self, trade_offs: TradeOffAnalysis) -> Self {
        self.trade_offs = trade_offs;
        self
    }

    /// Set estimated effort
    pub fn with_effort(mut self, hours: f64) -> Self {
        self.estimated_effort = hours;
        self
    }

    /// Set risk level
    pub fn with_risk(mut self, risk: u8) -> Self {
        self.risk_level = risk;
        self
    }
}

/// Proposed change to a statute
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposedChange {
    /// Change ID
    pub id: String,
    /// Statute ID to modify
    pub statute_id: String,
    /// Type of change
    pub change_type: ChangeType,
    /// Original text/value
    pub original: String,
    /// Proposed text/value
    pub proposed: String,
    /// Rationale for change
    pub rationale: String,
}

impl ProposedChange {
    /// Create a new proposed change
    pub fn new(
        statute_id: String,
        change_type: ChangeType,
        original: String,
        proposed: String,
        rationale: String,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            statute_id,
            change_type,
            original,
            proposed,
            rationale,
        }
    }
}

/// Type of change being proposed
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeType {
    /// Modify text content
    TextModification,
    /// Add new provision
    Addition,
    /// Remove provision
    Removal,
    /// Restructure organization
    Restructuring,
    /// Update metadata
    MetadataUpdate,
}

/// Trade-off analysis for a resolution
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TradeOffAnalysis {
    /// Benefits of the resolution
    pub benefits: Vec<String>,
    /// Drawbacks or concerns
    pub drawbacks: Vec<String>,
    /// Affected stakeholders
    pub stakeholders: Vec<String>,
    /// Change of legal complexity in percent (-100 to +100): the change of
    /// the number of condition nodes of the statutes involved, relative to
    /// their number before the change (saturating at +100 when the
    /// statutes had no conditions).
    pub complexity_delta: i32,
    /// Change of the compliance burden (-100 to +100). Not measured by this
    /// module: always `0`.
    pub compliance_burden_delta: i32,
}
