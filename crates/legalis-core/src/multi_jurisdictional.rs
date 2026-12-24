//! Multi-Jurisdictional Legal Reasoning
//!
//! This module provides tools for handling legal issues across multiple jurisdictions:
//! - Jurisdiction conflict resolution rules
//! - Choice-of-law heuristics
//! - Treaty and international law integration
//! - Federal/state/local hierarchy modeling
//! - Cross-border statute harmonization
//!
//! # Examples
//!
//! ```
//! use legalis_core::multi_jurisdictional::{JurisdictionConflictResolver, ConflictRule};
//!
//! let resolver = JurisdictionConflictResolver::new();
//! // Resolve conflicts between different jurisdictions
//! ```

use std::collections::{HashMap, HashSet};
use std::fmt;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::Statute;

/// A witness for people: the entailment procedure describes the empty
/// context (no atoms) with an empty string.
pub(crate) fn witness_text(witness: String) -> String {
    if witness.trim().is_empty() {
        "any context (neither statute has a condition)".to_string()
    } else {
        witness
    }
}

mod precedence;
pub mod preemption;
mod resolution;
mod similarity;

pub use precedence::PrecedenceTable;
pub use preemption::{
    Preemption, PreemptionError, PreemptionKind, PreemptionReport, UndecidedPreemption,
};

/// Jurisdiction hierarchy level
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum JurisdictionLevel {
    /// International law (treaties, conventions)
    International,
    /// Federal/national law
    Federal,
    /// State/provincial law
    State,
    /// Local/municipal law
    Local,
}

impl fmt::Display for JurisdictionLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JurisdictionLevel::International => write!(f, "International"),
            JurisdictionLevel::Federal => write!(f, "Federal"),
            JurisdictionLevel::State => write!(f, "State"),
            JurisdictionLevel::Local => write!(f, "Local"),
        }
    }
}

impl JurisdictionLevel {
    /// Get the precedence value (higher = more authoritative) under the
    /// default [`PrecedenceTable`]: international 40, federal 30, state 20,
    /// local 10 (0.1.6 ranked international law equal to local law, below
    /// state law). A legal system with another order uses its own table.
    pub fn precedence(&self) -> u8 {
        PrecedenceTable::default().rank(*self)
    }

    /// Check if this level supersedes another
    pub fn supersedes(&self, other: &JurisdictionLevel) -> bool {
        self.precedence() > other.precedence()
    }
}

/// Jurisdiction conflict resolution rule
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum ConflictRule {
    /// Lex superior - higher authority prevails
    LexSuperior,
    /// Lex specialis - more specific law prevails
    LexSpecialis,
    /// Lex posterior - later law prevails
    LexPosterior,
    /// Forum law - law of the forum prevails
    LexFori,
    /// Place of wrong - law where harm occurred
    LexLoci,
    /// Most significant relationship
    MostSignificantRelationship,
}

impl fmt::Display for ConflictRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConflictRule::LexSuperior => write!(f, "Lex Superior (Higher Authority)"),
            ConflictRule::LexSpecialis => write!(f, "Lex Specialis (More Specific)"),
            ConflictRule::LexPosterior => write!(f, "Lex Posterior (Later Law)"),
            ConflictRule::LexFori => write!(f, "Lex Fori (Forum Law)"),
            ConflictRule::LexLoci => write!(f, "Lex Loci (Place of Wrong)"),
            ConflictRule::MostSignificantRelationship => {
                write!(f, "Most Significant Relationship")
            }
        }
    }
}

impl ConflictRule {
    /// Get a description of when this rule applies
    pub fn description(&self) -> &str {
        match self {
            ConflictRule::LexSuperior => {
                "When laws from different hierarchical levels conflict, the higher authority prevails"
            }
            ConflictRule::LexSpecialis => {
                "When general and specific laws conflict, the more specific law prevails"
            }
            ConflictRule::LexPosterior => {
                "When laws from the same authority conflict, the later law prevails"
            }
            ConflictRule::LexFori => "The law of the forum (court's jurisdiction) applies",
            ConflictRule::LexLoci => "The law of the place where the wrongful act occurred applies",
            ConflictRule::MostSignificantRelationship => {
                "Apply the law of the jurisdiction with the most significant relationship to the issue"
            }
        }
    }
}

/// Result of jurisdiction conflict resolution
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ConflictResolution {
    /// The winning statute
    pub winner: String,
    /// The rule that was applied
    pub rule: ConflictRule,
    /// Explanation of why this resolution was chosen
    pub explanation: String,
    /// Alternative statutes that could apply
    pub alternatives: Vec<String>,
}

impl ConflictResolution {
    /// Create a new conflict resolution
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::multi_jurisdictional::{ConflictResolution, ConflictRule};
    ///
    /// let resolution = ConflictResolution::new(
    ///     "federal-statute-1",
    ///     ConflictRule::LexSuperior,
    ///     "Federal law supersedes state law",
    ///     vec!["state-statute-1".to_string()]
    /// );
    ///
    /// assert_eq!(resolution.winner, "federal-statute-1");
    /// ```
    pub fn new(
        winner: impl Into<String>,
        rule: ConflictRule,
        explanation: impl Into<String>,
        alternatives: Vec<String>,
    ) -> Self {
        Self {
            winner: winner.into(),
            rule,
            explanation: explanation.into(),
            alternatives,
        }
    }

    /// Whether a winner was determined (the deprecated
    /// `JurisdictionConflictResolver::resolve_conflict` returns an empty
    /// winner for a conflict no canon decides).
    #[must_use]
    pub fn is_resolved(&self) -> bool {
        !self.winner.is_empty()
    }
}

/// Why a conflict could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConflictError {
    /// No statute was given.
    #[error("no statutes to resolve")]
    NoStatutes,
    /// A statute id is not registered with the resolver.
    #[error("unknown statute: {0}")]
    UnknownStatute(String),
    /// No canon decided between the candidates.
    #[error("conflict between {candidates:?} is not resolved: {reason}")]
    Unresolved {
        /// The candidates that remained.
        candidates: Vec<String>,
        /// What was tried.
        reason: String,
    },
}

/// Jurisdiction conflict resolver
///
/// Resolves conflicts between statutes from different jurisdictions
/// using established choice-of-law principles.
///
/// # Examples
///
/// ```
/// use legalis_core::multi_jurisdictional::{JurisdictionConflictResolver, JurisdictionLevel};
/// use legalis_core::{Statute, Effect, EffectType};
///
/// let mut resolver = JurisdictionConflictResolver::new();
///
/// let federal_statute = Statute::new("fed-1", "Federal Rule", Effect::new(EffectType::Grant, "Right"));
/// let state_statute = Statute::new("state-1", "State Rule", Effect::new(EffectType::Grant, "Right"));
///
/// resolver.add_statute_with_level(federal_statute, JurisdictionLevel::Federal);
/// resolver.add_statute_with_level(state_statute, JurisdictionLevel::State);
///
/// // Federal law should win due to lex superior
/// let resolution = resolver.try_resolve_conflict(&["fed-1", "state-1"])?;
/// assert_eq!(resolution.winner, "fed-1");
/// # Ok::<(), legalis_core::multi_jurisdictional::ConflictError>(())
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct JurisdictionConflictResolver {
    /// Statutes indexed by ID
    statutes: HashMap<String, Statute>,
    /// Jurisdiction levels for each statute
    levels: HashMap<String, JurisdictionLevel>,
    /// Ranks of the levels for lex superior
    #[cfg_attr(feature = "serde", serde(default))]
    precedence: PrecedenceTable,
}

impl JurisdictionConflictResolver {
    /// Create a new jurisdiction conflict resolver
    pub fn new() -> Self {
        Self {
            statutes: HashMap::new(),
            levels: HashMap::new(),
            precedence: PrecedenceTable::default(),
        }
    }

    /// Replaces the ranks of the levels used by lex superior (the default
    /// is [`PrecedenceTable::international_supreme`]).
    #[must_use]
    pub fn with_precedence_table(mut self, table: PrecedenceTable) -> Self {
        self.precedence = table;
        self
    }

    /// Add a statute with its jurisdiction level
    pub fn add_statute_with_level(&mut self, statute: Statute, level: JurisdictionLevel) {
        let id = statute.id.clone();
        self.statutes.insert(id.clone(), statute);
        self.levels.insert(id, level);
    }

    /// Resolve conflict between multiple statutes.
    ///
    /// The same as [`JurisdictionConflictResolver::try_resolve_conflict`],
    /// except that an error becomes a resolution with an empty `winner`
    /// ([`ConflictResolution::is_resolved`] is false), the reason in
    /// `explanation` (prefixed `Unresolved: `) and all candidates as
    /// `alternatives`. Its `rule` is then
    /// [`ConflictRule::MostSignificantRelationship`], the rule 0.1.6 named
    /// when nothing decided, only because the 0.1.6 type has no value for
    /// "no rule decided": it was not applied.
    #[deprecated(
        since = "0.1.7",
        note = "an unresolved conflict needs a rule value that was not applied; use JurisdictionConflictResolver::try_resolve_conflict"
    )]
    pub fn resolve_conflict(&self, statute_ids: &[&str]) -> ConflictResolution {
        match self.try_resolve_conflict(statute_ids) {
            Ok(resolution) => resolution,
            Err(error) => ConflictResolution::new(
                "",
                ConflictRule::MostSignificantRelationship,
                format!("Unresolved: {error}"),
                statute_ids.iter().map(|s| s.to_string()).collect(),
            ),
        }
    }

    /// Resolves a conflict by the canons of lex superior, lex specialis and
    /// lex posterior, in that order (see the `resolution` module of this
    /// crate for what each decides). One statute is no conflict and wins
    /// with the rule `LexSuperior`.
    ///
    /// # Errors
    ///
    /// [`ConflictError`]: no statute, an unregistered statute, or no canon
    /// decides.
    pub fn try_resolve_conflict(
        &self,
        statute_ids: &[&str],
    ) -> Result<ConflictResolution, ConflictError> {
        if statute_ids.is_empty() {
            return Err(ConflictError::NoStatutes);
        }
        let mut ids: Vec<&str> = Vec::new();
        for &id in statute_ids {
            if !self.statutes.contains_key(id) || !self.levels.contains_key(id) {
                return Err(ConflictError::UnknownStatute(id.to_string()));
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let others = |winner: &str| -> Vec<String> {
            ids.iter()
                .filter(|id| **id != winner)
                .map(|s| s.to_string())
                .collect()
        };
        if let [only] = ids.as_slice() {
            return Ok(ConflictResolution::new(
                *only,
                ConflictRule::LexSuperior,
                "Only one statute - no conflict",
                vec![],
            ));
        }

        // 1. Lex superior.
        let rank = |id: &str| -> u8 {
            self.levels
                .get(id)
                .map_or(0, |level| self.precedence.rank(*level))
        };
        let top_rank = ids.iter().map(|id| rank(id)).max().unwrap_or(0);
        let group: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| rank(id) == top_rank)
            .collect();
        if let [winner] = group.as_slice() {
            let level = self.levels.get(*winner).copied();
            return Ok(ConflictResolution::new(
                *winner,
                ConflictRule::LexSuperior,
                format!(
                    "{} law supersedes lower jurisdiction laws",
                    level.map_or_else(|| "Higher".to_string(), |l| l.to_string())
                ),
                others(winner),
            ));
        }

        // 2. Lex specialis.
        let mut notes: Vec<String> = Vec::new();
        match self.most_specific(&group) {
            Ok(Some(winner)) => {
                return Ok(ConflictResolution::new(
                    winner,
                    ConflictRule::LexSpecialis,
                    format!(
                        "'{winner}' applies in strictly fewer cases than each competing statute of the same rank, so it is the more specific law"
                    ),
                    others(winner),
                ));
            }
            Ok(None) => notes.push("none is more specific than all the others".to_string()),
            Err(reason) => notes.push(format!("specificity is not decided ({reason})")),
        }

        // 3. Lex posterior.
        let dates: Vec<_> = group
            .iter()
            .map(|id| self.statutes.get(*id).and_then(resolution::enactment_date))
            .collect();
        if dates.iter().all(Option::is_some) {
            let latest = dates.iter().flatten().max().copied();
            let at_latest: Vec<&str> = group
                .iter()
                .zip(&dates)
                .filter(|(_, d)| **d == latest)
                .map(|(id, _)| *id)
                .collect();
            if let ([winner], Some(date)) = (at_latest.as_slice(), latest) {
                return Ok(ConflictResolution::new(
                    *winner,
                    ConflictRule::LexPosterior,
                    format!("'{winner}' was enacted last ({date})"),
                    others(winner),
                ));
            }
            notes.push("the latest date of enactment is shared".to_string());
        } else {
            notes.push("a candidate has no date of enactment".to_string());
        }

        Err(ConflictError::Unresolved {
            candidates: group.iter().map(|s| s.to_string()).collect(),
            reason: notes.join("; "),
        })
    }

    /// The candidate that is strictly more specific than every other, if
    /// there is one.
    fn most_specific<'a>(&self, group: &[&'a str]) -> Result<Option<&'a str>, String> {
        let mut winner = None;
        for &candidate in group {
            let Some(narrow) = self.statutes.get(candidate) else {
                continue;
            };
            let mut dominates = true;
            for &other in group {
                if other == candidate {
                    continue;
                }
                let Some(wide) = self.statutes.get(other) else {
                    dominates = false;
                    break;
                };
                let forward = crate::subsumption::applicability_entails(narrow, wide)
                    .map_err(|e| e.to_string())?;
                let backward = crate::subsumption::applicability_entails(wide, narrow)
                    .map_err(|e| e.to_string())?;
                if !forward || backward {
                    dominates = false;
                    break;
                }
            }
            if dominates {
                winner = Some(candidate);
                break;
            }
        }
        Ok(winner)
    }

    /// Get statute by ID
    pub fn get_statute(&self, id: &str) -> Option<&Statute> {
        self.statutes.get(id)
    }

    /// Get jurisdiction level for a statute
    pub fn get_level(&self, id: &str) -> Option<JurisdictionLevel> {
        self.levels.get(id).copied()
    }

    /// Get all statutes at a specific level
    pub fn statutes_at_level(&self, level: JurisdictionLevel) -> Vec<&Statute> {
        self.levels
            .iter()
            .filter(|(_, l)| **l == level)
            .filter_map(|(id, _)| self.statutes.get(id))
            .collect()
    }

    /// Count statutes by level
    pub fn count_by_level(&self, level: JurisdictionLevel) -> usize {
        self.levels.iter().filter(|(_, l)| **l == level).count()
    }
}

impl Default for JurisdictionConflictResolver {
    fn default() -> Self {
        Self::new()
    }
}

/// Choice-of-law analyzer
///
/// Determines which jurisdiction's law should apply to a legal issue
/// based on connecting factors and choice-of-law rules.
///
/// # Examples
///
/// ```
/// use legalis_core::multi_jurisdictional::{ChoiceOfLawAnalyzer, ConnectingFactor};
///
/// let mut analyzer = ChoiceOfLawAnalyzer::new();
/// analyzer.add_factor(ConnectingFactor::PlaceOfPerformance, "California");
/// analyzer.add_factor(ConnectingFactor::DomicileOfParties, "New York");
///
/// let recommendation = analyzer.recommend_jurisdiction();
/// assert!(recommendation.is_some());
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ChoiceOfLawAnalyzer {
    /// Connecting factors and their jurisdictions
    factors: HashMap<ConnectingFactor, String>,
}

/// Connecting factors for choice of law
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum ConnectingFactor {
    /// Where the contract was formed
    PlaceOfContract,
    /// Where the contract is performed
    PlaceOfPerformance,
    /// Where the wrongful act occurred
    PlaceOfWrong,
    /// Where the injury occurred
    PlaceOfInjury,
    /// Domicile of the parties
    DomicileOfParties,
    /// Habitual residence
    HabitualResidence,
    /// Location of property
    SitusOfProperty,
    /// Place of business
    PlaceOfBusiness,
    /// Forum selection clause
    ForumSelection,
}

impl fmt::Display for ConnectingFactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectingFactor::PlaceOfContract => write!(f, "Place of Contract"),
            ConnectingFactor::PlaceOfPerformance => write!(f, "Place of Performance"),
            ConnectingFactor::PlaceOfWrong => write!(f, "Place of Wrong"),
            ConnectingFactor::PlaceOfInjury => write!(f, "Place of Injury"),
            ConnectingFactor::DomicileOfParties => write!(f, "Domicile of Parties"),
            ConnectingFactor::HabitualResidence => write!(f, "Habitual Residence"),
            ConnectingFactor::SitusOfProperty => write!(f, "Situs of Property"),
            ConnectingFactor::PlaceOfBusiness => write!(f, "Place of Business"),
            ConnectingFactor::ForumSelection => write!(f, "Forum Selection"),
        }
    }
}

impl ConnectingFactor {
    /// Get the weight/importance of this factor (higher = more important)
    pub fn weight(&self) -> u8 {
        match self {
            ConnectingFactor::ForumSelection => 90,
            ConnectingFactor::PlaceOfWrong => 80,
            ConnectingFactor::PlaceOfInjury => 75,
            ConnectingFactor::PlaceOfPerformance => 70,
            ConnectingFactor::DomicileOfParties => 60,
            ConnectingFactor::HabitualResidence => 55,
            ConnectingFactor::PlaceOfContract => 50,
            ConnectingFactor::PlaceOfBusiness => 45,
            ConnectingFactor::SitusOfProperty => 40,
        }
    }
}

impl ChoiceOfLawAnalyzer {
    /// Create a new choice-of-law analyzer
    pub fn new() -> Self {
        Self {
            factors: HashMap::new(),
        }
    }

    /// Add a connecting factor
    pub fn add_factor(&mut self, factor: ConnectingFactor, jurisdiction: impl Into<String>) {
        self.factors.insert(factor, jurisdiction.into());
    }

    /// Recommend which jurisdiction's law should apply
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::multi_jurisdictional::{ChoiceOfLawAnalyzer, ConnectingFactor};
    ///
    /// let mut analyzer = ChoiceOfLawAnalyzer::new();
    /// analyzer.add_factor(ConnectingFactor::ForumSelection, "Delaware");
    /// analyzer.add_factor(ConnectingFactor::PlaceOfPerformance, "California");
    ///
    /// let recommendation = analyzer.recommend_jurisdiction();
    /// assert_eq!(recommendation.as_deref(), Some("Delaware"));
    /// ```
    pub fn recommend_jurisdiction(&self) -> Option<String> {
        if self.factors.is_empty() {
            return None;
        }

        // Find the factor with the highest weight
        let mut max_weight = 0;
        let mut recommended = None;

        for (factor, jurisdiction) in &self.factors {
            let weight = factor.weight();
            if weight > max_weight {
                max_weight = weight;
                recommended = Some(jurisdiction.clone());
            }
        }

        recommended
    }

    /// Get all jurisdictions mentioned with their weights
    pub fn jurisdiction_weights(&self) -> HashMap<String, u8> {
        let mut weights: HashMap<String, u8> = HashMap::new();

        for (factor, jurisdiction) in &self.factors {
            let weight = factor.weight();
            *weights.entry(jurisdiction.clone()).or_insert(0) += weight;
        }

        weights
    }

    /// Get the most significant jurisdiction based on cumulative weights
    pub fn most_significant_jurisdiction(&self) -> Option<String> {
        let weights = self.jurisdiction_weights();
        weights.into_iter().max_by_key(|(_, w)| *w).map(|(j, _)| j)
    }

    /// Get all connecting factors
    pub fn factors(&self) -> &HashMap<ConnectingFactor, String> {
        &self.factors
    }

    /// Clear all factors
    pub fn clear(&mut self) {
        self.factors.clear();
    }
}

impl Default for ChoiceOfLawAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

/// International treaty or convention
///
/// Represents an international legal instrument that may override
/// or harmonize with domestic law.
///
/// # Examples
///
/// ```
/// use legalis_core::multi_jurisdictional::{Treaty, TreatyType};
///
/// let mut treaty = Treaty::new(
///     "CISG",
///     "UN Convention on Contracts for International Sale of Goods",
///     TreatyType::Convention
/// );
///
/// assert_eq!(treaty.id, "CISG");
/// treaty.add_signatory("US");
/// assert!(treaty.is_binding());
/// ```
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Treaty {
    /// Treaty identifier
    pub id: String,
    /// Full name of the treaty
    pub name: String,
    /// Type of treaty
    pub treaty_type: TreatyType,
    /// Signatory jurisdictions
    pub signatories: Vec<String>,
    /// Whether the treaty is self-executing
    pub self_executing: bool,
}

/// Type of international legal instrument
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum TreatyType {
    /// Bilateral treaty
    Bilateral,
    /// Multilateral treaty
    Multilateral,
    /// International convention
    Convention,
    /// Protocol (amendment to existing treaty)
    Protocol,
    /// Agreement
    Agreement,
}

impl fmt::Display for TreatyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TreatyType::Bilateral => write!(f, "Bilateral Treaty"),
            TreatyType::Multilateral => write!(f, "Multilateral Treaty"),
            TreatyType::Convention => write!(f, "Convention"),
            TreatyType::Protocol => write!(f, "Protocol"),
            TreatyType::Agreement => write!(f, "Agreement"),
        }
    }
}

impl Treaty {
    /// Create a new treaty
    pub fn new(id: impl Into<String>, name: impl Into<String>, treaty_type: TreatyType) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            treaty_type,
            signatories: Vec::new(),
            self_executing: false,
        }
    }

    /// Add a signatory jurisdiction
    pub fn add_signatory(&mut self, jurisdiction: impl Into<String>) {
        self.signatories.push(jurisdiction.into());
    }

    /// Check if a jurisdiction is a signatory
    pub fn is_signatory(&self, jurisdiction: &str) -> bool {
        self.signatories.iter().any(|s| s == jurisdiction)
    }

    /// Check if the treaty is binding
    pub fn is_binding(&self) -> bool {
        !self.signatories.is_empty()
    }

    /// Set whether the treaty is self-executing
    pub fn set_self_executing(&mut self, self_executing: bool) {
        self.self_executing = self_executing;
    }

    /// Check if treaty applies between two jurisdictions
    pub fn applies_between(&self, jurisdiction_a: &str, jurisdiction_b: &str) -> bool {
        self.is_signatory(jurisdiction_a) && self.is_signatory(jurisdiction_b)
    }
}

/// Federal-state-local hierarchy manager
///
/// Models the hierarchy of legal authority from federal down to local levels,
/// with proper preemption and supremacy rules.
///
/// # Examples
///
/// ```
/// use legalis_core::multi_jurisdictional::{HierarchyManager, JurisdictionLevel};
/// use legalis_core::{ComparisonOp, Condition, Statute, Effect, EffectType};
///
/// let mut manager = HierarchyManager::new();
///
/// let federal = Statute::new("fed-1", "Federal Rule", Effect::new(EffectType::Grant, "Voting"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
/// let state = Statute::new("state-1", "State Rule", Effect::new(EffectType::Revoke, "Voting"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
/// manager.add_statute(federal, JurisdictionLevel::Federal, None);
/// manager.add_statute(state, JurisdictionLevel::State, Some("fed-1".to_string()));
///
/// // Both apply to a 25-year-old and give opposite effects.
/// assert!(manager.has_federal_preemption("fed-1"));
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct HierarchyManager {
    /// Statutes organized by level
    statutes: HashMap<String, (Statute, JurisdictionLevel)>,
    /// Parent jurisdiction relationships
    parent_jurisdiction: HashMap<String, String>,
    /// Federal statutes that declare express preemption
    #[cfg_attr(feature = "serde", serde(default))]
    express_preemption: HashSet<String>,
    /// Ranks of the levels
    #[cfg_attr(feature = "serde", serde(default))]
    precedence: PrecedenceTable,
}

impl HierarchyManager {
    /// Create a new hierarchy manager
    pub fn new() -> Self {
        Self {
            statutes: HashMap::new(),
            parent_jurisdiction: HashMap::new(),
            express_preemption: HashSet::new(),
            precedence: PrecedenceTable::default(),
        }
    }

    /// Replaces the ranks of the levels (the default is
    /// [`PrecedenceTable::international_supreme`]).
    #[must_use]
    pub fn with_precedence_table(mut self, table: PrecedenceTable) -> Self {
        self.precedence = table;
        self
    }

    /// Add a statute at a specific level with optional parent jurisdiction
    pub fn add_statute(
        &mut self,
        statute: Statute,
        level: JurisdictionLevel,
        parent: Option<String>,
    ) {
        let id = statute.id.clone();
        self.statutes.insert(id.clone(), (statute, level));
        if let Some(parent_id) = parent {
            self.parent_jurisdiction.insert(id, parent_id);
        }
    }

    /// Whether a federal statute preempts at least one lower-level statute
    /// below it, expressly or by conflict (see the `preemption` module of
    /// this crate for the definitions).
    ///
    /// In 0.1.6 this was true for every federal statute. It is now true
    /// only when a preempted statute was found; it is false for an unknown
    /// or non-federal id, for a federal statute with nothing below it, and
    /// when the question could not be decided; use
    /// [`HierarchyManager::try_has_federal_preemption`] or
    /// [`HierarchyManager::preemption_report`] to tell those apart.
    pub fn has_federal_preemption(&self, federal_statute_id: &str) -> bool {
        self.try_has_federal_preemption(federal_statute_id)
            .unwrap_or(false)
    }

    /// Get the hierarchy path for a jurisdiction (local -> state -> federal)
    pub fn get_hierarchy_path(&self, jurisdiction_id: &str) -> Vec<String> {
        let mut path = vec![jurisdiction_id.to_string()];
        let mut current = jurisdiction_id;

        while let Some(parent) = self.parent_jurisdiction.get(current) {
            path.push(parent.clone());
            current = parent;
        }

        path
    }

    /// Find the highest authority statute that applies. Of statutes of the
    /// same rank the first in `statute_ids` is returned.
    pub fn highest_authority(&self, statute_ids: &[&str]) -> Option<String> {
        let mut highest: Option<(&str, u8)> = None;

        for &id in statute_ids {
            if let Some((_, level)) = self.statutes.get(id) {
                let rank = self.precedence.rank(*level);
                if highest.is_none_or(|(_, best)| rank > best) {
                    highest = Some((id, rank));
                }
            }
        }

        highest.map(|(id, _)| id.to_string())
    }

    /// Get statute by ID
    pub fn get_statute(&self, id: &str) -> Option<&Statute> {
        self.statutes.get(id).map(|(s, _)| s)
    }

    /// Get all statutes at a level
    pub fn statutes_at_level(&self, level: JurisdictionLevel) -> Vec<&Statute> {
        self.statutes
            .values()
            .filter(|(_, l)| *l == level)
            .map(|(s, _)| s)
            .collect()
    }
}

impl Default for HierarchyManager {
    fn default() -> Self {
        Self::new()
    }
}

/// A pair of statutes of two jurisdictions that conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarmonizationConflict {
    /// The statute of the first jurisdiction.
    pub statute_a_id: String,
    /// The statute of the second jurisdiction.
    pub statute_b_id: String,
    /// A context in which both apply.
    pub witness: String,
}

/// The result of [`StatuteHarmonizer::analyze_conflicts`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HarmonizationReport {
    /// Conflicting pairs.
    pub conflicts: Vec<HarmonizationConflict>,
    /// Pairs with opposed effects whose joint applicability was not
    /// decided: (id of the first, id of the second, reason).
    pub undecided: Vec<(String, String, String)>,
}

/// Cross-border statute harmonizer
///
/// Identifies similarities and conflicts between statutes from
/// different jurisdictions to facilitate harmonization.
///
/// # Examples
///
/// ```
/// use legalis_core::multi_jurisdictional::StatuteHarmonizer;
/// use legalis_core::{Statute, Effect, EffectType};
///
/// let mut harmonizer = StatuteHarmonizer::new();
///
/// let us_statute = Statute::new("us-1", "US Contract Law", Effect::new(EffectType::Grant, "R"));
/// let uk_statute = Statute::new("uk-1", "UK Contract Law", Effect::new(EffectType::Grant, "R"));
///
/// harmonizer.add_statute("US", us_statute);
/// harmonizer.add_statute("UK", uk_statute);
///
/// let similarities = harmonizer.find_similarities("US", "UK");
/// assert!(similarities >= 0.0 && similarities <= 1.0);
/// assert!(harmonizer.find_conflicts("US", "UK").is_empty());
/// ```
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct StatuteHarmonizer {
    /// Statutes by jurisdiction
    statutes_by_jurisdiction: HashMap<String, Vec<Statute>>,
}

impl StatuteHarmonizer {
    /// Create a new statute harmonizer
    pub fn new() -> Self {
        Self {
            statutes_by_jurisdiction: HashMap::new(),
        }
    }

    /// Add a statute to a jurisdiction
    pub fn add_statute(&mut self, jurisdiction: impl Into<String>, statute: Statute) {
        self.statutes_by_jurisdiction
            .entry(jurisdiction.into())
            .or_default()
            .push(statute);
    }

    fn corpus(&self) -> similarity::SimilarityModel {
        let mut jurisdictions: Vec<&String> = self.statutes_by_jurisdiction.keys().collect();
        jurisdictions.sort();
        similarity::SimilarityModel::new(
            jurisdictions
                .into_iter()
                .flat_map(|j| self.statutes_by_jurisdiction.get(j).into_iter().flatten()),
        )
    }

    /// The similarity of two statutes in `[0, 1]`: 0.5 TF-IDF cosine of
    /// title and effect description, 0.3 soft Jaccard similarity of the
    /// leaf conditions, 0.2 equality of the effect types (see the
    /// `similarity` module of this crate). The term statistics come from
    /// every statute added to the harmonizer, so the value depends on the
    /// corpus.
    pub fn statute_similarity(&self, a: &Statute, b: &Statute) -> f64 {
        self.corpus().statute_similarity(a, b)
    }

    /// Find similarity score between two jurisdictions' statutes (0.0 to 1.0).
    ///
    /// Every statute of one jurisdiction is paired with its most similar
    /// statute of the other ([`StatuteHarmonizer::statute_similarity`]) and
    /// the score is the mean of those best similarities over the statutes
    /// of both jurisdictions. It is 0 when a jurisdiction is unknown or has
    /// no statutes.
    pub fn find_similarities(&self, jurisdiction_a: &str, jurisdiction_b: &str) -> f64 {
        let statutes_a = self.statutes_by_jurisdiction.get(jurisdiction_a);
        let statutes_b = self.statutes_by_jurisdiction.get(jurisdiction_b);

        match (statutes_a, statutes_b) {
            (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => {
                let model = self.corpus();
                let best = |from: &[Statute], to: &[Statute]| -> f64 {
                    from.iter()
                        .map(|x| {
                            to.iter()
                                .map(|y| model.statute_similarity(x, y))
                                .fold(0.0, f64::max)
                        })
                        .sum()
                };
                (best(a, b) + best(b, a)) / (a.len() + b.len()) as f64
            }
            _ => 0.0,
        }
    }

    /// Find potential conflicts between jurisdictions.
    ///
    /// A pair `(a, b)` of statute ids is a conflict when the effects of the
    /// two statutes are opposed (Grant against Revoke, Obligation against
    /// Prohibition) on the same subject, and both statutes can apply in one
    /// context. The subject is the same when the effect descriptions are
    /// equal or their TF-IDF cosine similarity is at least
    /// [`StatuteHarmonizer::SAME_SUBJECT_THRESHOLD`]. Whether both can
    /// apply is decided exactly; pairs that could not be decided are not
    /// listed here: use [`StatuteHarmonizer::analyze_conflicts`].
    pub fn find_conflicts(
        &self,
        jurisdiction_a: &str,
        jurisdiction_b: &str,
    ) -> Vec<(String, String)> {
        self.analyze_conflicts(jurisdiction_a, jurisdiction_b)
            .conflicts
            .into_iter()
            .map(|c| (c.statute_a_id, c.statute_b_id))
            .collect()
    }

    /// The effect-description similarity from which two opposed effects
    /// count as being about the same subject.
    pub const SAME_SUBJECT_THRESHOLD: f64 = 0.5;

    /// Conflicts between two jurisdictions with their witnesses, and the
    /// pairs whose overlap could not be decided. Pairs are in order of
    /// `jurisdiction_a`'s statutes, then `jurisdiction_b`'s.
    pub fn analyze_conflicts(
        &self,
        jurisdiction_a: &str,
        jurisdiction_b: &str,
    ) -> HarmonizationReport {
        let mut report = HarmonizationReport::default();
        let (Some(a), Some(b)) = (
            self.statutes_by_jurisdiction.get(jurisdiction_a),
            self.statutes_by_jurisdiction.get(jurisdiction_b),
        ) else {
            return report;
        };
        let model = self.corpus();
        for statute_a in a {
            for statute_b in b {
                let opposed = {
                    use crate::EffectType::{Grant, Obligation, Prohibition, Revoke};
                    matches!(
                        (&statute_a.effect.effect_type, &statute_b.effect.effect_type),
                        (Grant, Revoke)
                            | (Revoke, Grant)
                            | (Obligation, Prohibition)
                            | (Prohibition, Obligation)
                    )
                };
                if !opposed {
                    continue;
                }
                let same_subject = statute_a.effect.description == statute_b.effect.description
                    || model.text_similarity(
                        &statute_a.effect.description,
                        &statute_b.effect.description,
                    ) >= Self::SAME_SUBJECT_THRESHOLD;
                if !same_subject {
                    continue;
                }
                match crate::contradiction::joint_applicability(statute_a, statute_b) {
                    Ok(Some(witness)) => report.conflicts.push(HarmonizationConflict {
                        statute_a_id: statute_a.id.clone(),
                        statute_b_id: statute_b.id.clone(),
                        witness: witness_text(witness),
                    }),
                    Ok(None) => {}
                    Err(reason) => {
                        report
                            .undecided
                            .push((statute_a.id.clone(), statute_b.id.clone(), reason))
                    }
                }
            }
        }
        report
    }

    /// Get all jurisdictions
    pub fn jurisdictions(&self) -> Vec<String> {
        self.statutes_by_jurisdiction.keys().cloned().collect()
    }

    /// Get statutes for a jurisdiction
    pub fn get_statutes(&self, jurisdiction: &str) -> Option<&Vec<Statute>> {
        self.statutes_by_jurisdiction.get(jurisdiction)
    }

    /// Count total statutes
    pub fn total_statutes(&self) -> usize {
        self.statutes_by_jurisdiction
            .values()
            .map(|v| v.len())
            .sum()
    }
}

impl Default for StatuteHarmonizer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effect, EffectType};

    #[test]
    fn test_jurisdiction_level_precedence() {
        assert!(JurisdictionLevel::Federal.precedence() > JurisdictionLevel::State.precedence());
        assert!(JurisdictionLevel::Federal.supersedes(&JurisdictionLevel::State));
    }

    #[test]
    fn test_conflict_rule_display() {
        assert_eq!(
            ConflictRule::LexSuperior.to_string(),
            "Lex Superior (Higher Authority)"
        );
    }

    #[test]
    fn test_jurisdiction_conflict_resolver() {
        let mut resolver = JurisdictionConflictResolver::new();

        let fed = Statute::new(
            "fed-1",
            "Federal Law",
            Effect::new(EffectType::Grant, "Right"),
        );
        let state = Statute::new(
            "state-1",
            "State Law",
            Effect::new(EffectType::Grant, "Right"),
        );

        resolver.add_statute_with_level(fed, JurisdictionLevel::Federal);
        resolver.add_statute_with_level(state, JurisdictionLevel::State);

        let resolution = resolver
            .try_resolve_conflict(&["fed-1", "state-1"])
            .unwrap();
        assert_eq!(resolution.winner, "fed-1");
        assert_eq!(resolution.rule, ConflictRule::LexSuperior);
    }

    #[test]
    fn test_choice_of_law_analyzer() {
        let mut analyzer = ChoiceOfLawAnalyzer::new();
        analyzer.add_factor(ConnectingFactor::ForumSelection, "Delaware");
        analyzer.add_factor(ConnectingFactor::PlaceOfPerformance, "California");

        let recommendation = analyzer.recommend_jurisdiction();
        assert_eq!(recommendation.as_deref(), Some("Delaware"));
    }

    #[test]
    fn test_connecting_factor_weights() {
        assert!(
            ConnectingFactor::ForumSelection.weight() > ConnectingFactor::PlaceOfContract.weight()
        );
    }

    #[test]
    fn test_most_significant_jurisdiction() {
        let mut analyzer = ChoiceOfLawAnalyzer::new();
        analyzer.add_factor(ConnectingFactor::PlaceOfContract, "NY");
        analyzer.add_factor(ConnectingFactor::PlaceOfPerformance, "NY");
        analyzer.add_factor(ConnectingFactor::DomicileOfParties, "CA");

        let most_sig = analyzer.most_significant_jurisdiction();
        assert_eq!(most_sig.as_deref(), Some("NY"));
    }

    #[test]
    fn test_statutes_at_level() {
        let mut resolver = JurisdictionConflictResolver::new();

        let fed1 = Statute::new("fed-1", "Federal 1", Effect::new(EffectType::Grant, "R1"));
        let fed2 = Statute::new("fed-2", "Federal 2", Effect::new(EffectType::Grant, "R2"));
        let state1 = Statute::new("state-1", "State 1", Effect::new(EffectType::Grant, "R3"));

        resolver.add_statute_with_level(fed1, JurisdictionLevel::Federal);
        resolver.add_statute_with_level(fed2, JurisdictionLevel::Federal);
        resolver.add_statute_with_level(state1, JurisdictionLevel::State);

        let federal_statutes = resolver.statutes_at_level(JurisdictionLevel::Federal);
        assert_eq!(federal_statutes.len(), 2);
        assert_eq!(resolver.count_by_level(JurisdictionLevel::Federal), 2);
    }

    #[test]
    fn test_treaty_creation() {
        let mut treaty = Treaty::new(
            "CISG",
            "UN Convention on International Sale of Goods",
            TreatyType::Convention,
        );
        assert_eq!(treaty.id, "CISG");
        assert!(!treaty.is_binding());

        treaty.add_signatory("US");
        treaty.add_signatory("Germany");

        assert!(treaty.is_binding());
        assert!(treaty.is_signatory("US"));
        assert!(treaty.applies_between("US", "Germany"));
        assert!(!treaty.applies_between("US", "UK"));
    }

    #[test]
    fn test_hierarchy_manager() {
        let mut manager = HierarchyManager::new();

        let federal = Statute::new("fed-1", "Federal Law", Effect::new(EffectType::Grant, "R"));
        let state = Statute::new("state-1", "State Law", Effect::new(EffectType::Grant, "R"));

        manager.add_statute(federal, JurisdictionLevel::Federal, None);
        manager.add_statute(state, JurisdictionLevel::State, Some("fed-1".to_string()));

        // The state statute does not conflict with the federal one: not
        // preempted (0.1.6 answered true for every federal statute).
        assert!(!manager.has_federal_preemption("fed-1"));
        assert!(!manager.has_federal_preemption("state-1"));

        let path = manager.get_hierarchy_path("state-1");
        assert_eq!(path.len(), 2);
        assert_eq!(path[0], "state-1");
        assert_eq!(path[1], "fed-1");
    }

    #[test]
    fn test_statute_harmonizer() {
        let mut harmonizer = StatuteHarmonizer::new();

        let us1 = Statute::new("us-1", "Contract Law", Effect::new(EffectType::Grant, "R1"));
        let us2 = Statute::new(
            "us-2",
            "Property Law",
            Effect::new(EffectType::Obligation, "O1"),
        );
        let uk1 = Statute::new("uk-1", "Contract Law", Effect::new(EffectType::Grant, "R1"));

        harmonizer.add_statute("US", us1);
        harmonizer.add_statute("US", us2);
        harmonizer.add_statute("UK", uk1);

        let similarity = harmonizer.find_similarities("US", "UK");
        assert!(similarity > 0.0);
        assert_eq!(harmonizer.total_statutes(), 3);
    }

    #[test]
    fn test_hierarchy_highest_authority() {
        let mut manager = HierarchyManager::new();

        let fed = Statute::new("fed-1", "Federal", Effect::new(EffectType::Grant, "R"));
        let state = Statute::new("state-1", "State", Effect::new(EffectType::Grant, "R"));
        let local = Statute::new("local-1", "Local", Effect::new(EffectType::Grant, "R"));

        manager.add_statute(fed, JurisdictionLevel::Federal, None);
        manager.add_statute(state, JurisdictionLevel::State, None);
        manager.add_statute(local, JurisdictionLevel::Local, None);

        let highest = manager.highest_authority(&["fed-1", "state-1", "local-1"]);
        assert_eq!(highest.as_deref(), Some("fed-1"));
    }
}

#[cfg(test)]
mod behaviour_tests;
