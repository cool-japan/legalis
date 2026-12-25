//! Cross-Domain Verification Module
//!
//! This module provides multi-jurisdictional coherence checking, treaty compliance verification,
//! international law conflict detection, and cross-border regulation analysis.
//!
//! # Examples
//!
//! ```
//! use legalis_verifier::cross_domain_verification::*;
//! use legalis_core::{Statute, Effect, EffectType};
//!
//! let config = CrossDomainConfig::default();
//! let verifier = CrossDomainVerifier::new(config);
//!
//! let statutes = vec![
//!     Statute::new("EU-GDPR-ART5", "GDPR Article 5", Effect::new(EffectType::Obligation, "Data protection")),
//!     Statute::new("US-CCPA-1798", "CCPA Section 1798", Effect::new(EffectType::Obligation, "Consumer privacy")),
//! ];
//!
//! let result = verifier.verify_cross_jurisdictional_coherence(&statutes);
//! ```

use crate::Statute;
use crate::checks::UNDECIDED_PREFIX;
use crate::checks::logic::{Decision, can_apply_together};
use crate::checks::pairs::{effects_conflict_by_subject, opposite_effects};
use crate::error::VerifierError;
use legalis_core::similarity::{statute_similarity, text_similarity};
use legalis_core::text::normalize::matching_key;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[cfg(test)]
mod tests_real;
mod treaty;

pub use treaty::{
    RequirementOutcome, RequirementStatus, TreatyAssessment, TreatyInstrument, TreatyRequirement,
    TreatyRule, TreatyScope,
};

/// The severity of a conflict established by a common case.
const SEVERITY_ESTABLISHED: u8 = 100;
/// The severity of a pair whose conflict was not decided.
const SEVERITY_UNDECIDED: u8 = 50;

/// Whether a jurisdiction names an international body: the word `UN` (in
/// capitals), the word "international" or the words "United Nations".
fn is_international_jurisdiction(jurisdiction: &str) -> bool {
    let words: Vec<&str> = jurisdiction
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words
        .iter()
        .any(|w| *w == "UN" || w.eq_ignore_ascii_case("international"))
        || words
            .windows(2)
            .any(|w| w[0].eq_ignore_ascii_case("united") && w[1].eq_ignore_ascii_case("nations"))
}

/// Configuration for cross-domain verification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossDomainConfig {
    /// Enable treaty compliance checking
    pub enable_treaty_compliance: bool,
    /// Enable international law conflict detection
    pub enable_international_conflicts: bool,
    /// Enable cross-border analysis
    pub enable_cross_border: bool,
    /// How similar (0.0-1.0) two differing effect descriptions must be for
    /// opposed effects on them to be reported as an ambiguity
    pub similarity_threshold: f64,
    /// Enable automatic harmonization suggestions
    pub enable_harmonization_suggestions: bool,
    /// Maximum depth for jurisdictional hierarchy analysis
    pub max_hierarchy_depth: usize,
}

impl Default for CrossDomainConfig {
    fn default() -> Self {
        Self {
            enable_treaty_compliance: true,
            enable_international_conflicts: true,
            enable_cross_border: true,
            similarity_threshold: 0.7,
            enable_harmonization_suggestions: true,
            max_hierarchy_depth: 5,
        }
    }
}

/// Jurisdiction level in the legal hierarchy
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum JurisdictionLevel {
    /// International law (UN, treaties, etc.)
    International,
    /// Regional law (EU, ASEAN, etc.)
    Regional,
    /// National/federal law
    National,
    /// State/provincial law
    State,
    /// Local/municipal law
    Local,
}

impl std::fmt::Display for JurisdictionLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JurisdictionLevel::International => write!(f, "International"),
            JurisdictionLevel::Regional => write!(f, "Regional"),
            JurisdictionLevel::National => write!(f, "National"),
            JurisdictionLevel::State => write!(f, "State"),
            JurisdictionLevel::Local => write!(f, "Local"),
        }
    }
}

/// Cross-jurisdictional conflict
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossJurisdictionalConflict {
    /// Conflict ID
    pub id: String,
    /// Statute IDs involved
    pub statute_ids: Vec<String>,
    /// Jurisdictions involved
    pub jurisdictions: Vec<String>,
    /// Conflict type
    pub conflict_type: ConflictType,
    /// Severity (0-100)
    pub severity: u8,
    /// Description
    pub description: String,
    /// Harmonization suggestion
    pub harmonization_suggestion: Option<String>,
    /// Applicable treaties/conventions
    pub applicable_treaties: Vec<String>,
}

impl CrossJurisdictionalConflict {
    /// Create a new cross-jurisdictional conflict
    pub fn new(
        statute_ids: Vec<String>,
        jurisdictions: Vec<String>,
        conflict_type: ConflictType,
        severity: u8,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            statute_ids,
            jurisdictions,
            conflict_type,
            severity,
            description: String::new(),
            harmonization_suggestion: None,
            applicable_treaties: Vec::new(),
        }
    }

    /// Add description
    pub fn with_description(mut self, description: String) -> Self {
        self.description = description;
        self
    }

    /// Add harmonization suggestion
    pub fn with_harmonization(mut self, suggestion: String) -> Self {
        self.harmonization_suggestion = Some(suggestion);
        self
    }

    /// Add applicable treaty
    pub fn add_treaty(&mut self, treaty: String) {
        self.applicable_treaties.push(treaty);
    }
}

/// Type of cross-jurisdictional conflict
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictType {
    /// Direct contradiction between jurisdictions
    DirectContradiction,
    /// Extraterritorial overreach
    ExtraterritorialOverreach,
    /// Treaty violation
    TreatyViolation,
    /// Harmonization gap
    HarmonizationGap,
    /// Jurisdictional ambiguity
    JurisdictionalAmbiguity,
    /// Mutual recognition issue
    MutualRecognitionIssue,
}

impl std::fmt::Display for ConflictType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConflictType::DirectContradiction => write!(f, "Direct Contradiction"),
            ConflictType::ExtraterritorialOverreach => write!(f, "Extraterritorial Overreach"),
            ConflictType::TreatyViolation => write!(f, "Treaty Violation"),
            ConflictType::HarmonizationGap => write!(f, "Harmonization Gap"),
            ConflictType::JurisdictionalAmbiguity => write!(f, "Jurisdictional Ambiguity"),
            ConflictType::MutualRecognitionIssue => write!(f, "Mutual Recognition Issue"),
        }
    }
}

/// Treaty compliance result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreatyComplianceResult {
    /// Treaty ID/name
    pub treaty_id: String,
    /// Statute ID being checked
    pub statute_id: String,
    /// Compliance status
    pub is_compliant: bool,
    /// Violations found
    pub violations: Vec<String>,
    /// Relevant treaty articles
    pub relevant_articles: Vec<String>,
    /// Compliance score (0-100)
    pub compliance_score: u8,
}

impl TreatyComplianceResult {
    /// Create a new treaty compliance result
    pub fn new(treaty_id: String, statute_id: String, is_compliant: bool) -> Self {
        Self {
            treaty_id,
            statute_id,
            is_compliant,
            violations: Vec::new(),
            relevant_articles: Vec::new(),
            compliance_score: if is_compliant { 100 } else { 0 },
        }
    }

    /// Add violation
    pub fn add_violation(&mut self, violation: String) {
        self.violations.push(violation);
        self.is_compliant = false;
        // 20 points per violation, never below 0 (the score of five or more
        // violations is 0).
        let lost = u32::try_from(self.violations.len())
            .unwrap_or(u32::MAX)
            .saturating_mul(20);
        self.compliance_score = u8::try_from(100u32.saturating_sub(lost)).unwrap_or(0);
    }

    /// Add relevant article
    pub fn add_article(&mut self, article: String) {
        self.relevant_articles.push(article);
    }
}

/// Cross-border regulation analysis
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossBorderAnalysis {
    /// Analysis ID
    pub id: String,
    /// Source jurisdiction
    pub source_jurisdiction: String,
    /// Target jurisdiction
    pub target_jurisdiction: String,
    /// Applicable statutes in source
    pub source_statutes: Vec<String>,
    /// Applicable statutes in target
    pub target_statutes: Vec<String>,
    /// Compatibility score (0-100)
    pub compatibility_score: u8,
    /// Key differences
    pub differences: Vec<String>,
    /// Harmonization opportunities
    pub harmonization_opportunities: Vec<String>,
}

impl CrossBorderAnalysis {
    /// Create a new cross-border analysis
    pub fn new(source: String, target: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            source_jurisdiction: source,
            target_jurisdiction: target,
            source_statutes: Vec::new(),
            target_statutes: Vec::new(),
            compatibility_score: 50,
            differences: Vec::new(),
            harmonization_opportunities: Vec::new(),
        }
    }

    /// Add source statute
    pub fn add_source_statute(&mut self, statute_id: String) {
        self.source_statutes.push(statute_id);
    }

    /// Add target statute
    pub fn add_target_statute(&mut self, statute_id: String) {
        self.target_statutes.push(statute_id);
    }

    /// Add difference
    pub fn add_difference(&mut self, difference: String) {
        self.differences.push(difference);
        self.compatibility_score = self.compatibility_score.saturating_sub(10);
    }

    /// Add harmonization opportunity
    pub fn add_harmonization_opportunity(&mut self, opportunity: String) {
        self.harmonization_opportunities.push(opportunity);
    }
}

/// Global legal consistency check
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalConsistencyCheck {
    /// Total statutes analyzed
    pub total_statutes: usize,
    /// Jurisdictions covered
    pub jurisdictions: HashSet<String>,
    /// Consistency score (0-100)
    pub consistency_score: u8,
    /// Detected conflicts
    pub conflicts: Vec<CrossJurisdictionalConflict>,
    /// Harmonization gaps
    pub harmonization_gaps: Vec<String>,
    /// Treaty compliance issues
    pub treaty_issues: Vec<String>,
}

impl Default for GlobalConsistencyCheck {
    fn default() -> Self {
        Self {
            total_statutes: 0,
            jurisdictions: HashSet::new(),
            consistency_score: 100,
            conflicts: Vec::new(),
            harmonization_gaps: Vec::new(),
            treaty_issues: Vec::new(),
        }
    }
}

impl GlobalConsistencyCheck {
    /// Add conflict
    pub fn add_conflict(&mut self, conflict: CrossJurisdictionalConflict) {
        self.conflicts.push(conflict);
        self.consistency_score = self.consistency_score.saturating_sub(5);
    }

    /// Add harmonization gap
    pub fn add_harmonization_gap(&mut self, gap: String) {
        self.harmonization_gaps.push(gap);
        self.consistency_score = self.consistency_score.saturating_sub(3);
    }

    /// Add treaty issue
    pub fn add_treaty_issue(&mut self, issue: String) {
        self.treaty_issues.push(issue);
        self.consistency_score = self.consistency_score.saturating_sub(7);
    }
}

/// Cross-domain verifier
pub struct CrossDomainVerifier {
    /// Configuration
    config: CrossDomainConfig,
    /// The treaties registered for compliance checks, by id
    treaties: HashMap<String, TreatyInstrument>,
}

impl CrossDomainVerifier {
    /// Create a new cross-domain verifier. No treaty is registered: this
    /// crate does not ship encodings of real treaties (see
    /// [`register_treaty`](Self::register_treaty)).
    pub fn new(config: CrossDomainConfig) -> Self {
        Self {
            config,
            treaties: HashMap::new(),
        }
    }

    /// Register a treaty for compliance checks, replacing an earlier one with
    /// the same id.
    pub fn register_treaty(&mut self, treaty: TreatyInstrument) {
        self.treaties.insert(treaty.id.clone(), treaty);
    }

    /// The ids of the registered treaties, sorted.
    #[must_use]
    pub fn treaty_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.treaties.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Verify cross-jurisdictional coherence.
    ///
    /// Two statutes of different jurisdictions conflict
    /// ([`ConflictType::DirectContradiction`], severity 100) when their
    /// effects are opposed (Grant / Revoke, Obligation / Prohibition) on the
    /// same subject - effect descriptions equal up to spelling
    /// ([`matching_key`]) - and a case exists in which both apply, which is
    /// decided from their conditions and periods of validity. Titles play no
    /// role. When the overlap is not decided, or the descriptions are only
    /// similar (at least `similarity_threshold`), the pair is reported as
    /// [`ConflictType::JurisdictionalAmbiguity`], severity 50, with a
    /// description that starts with "undecided: ".
    ///
    /// A harmonization gap is a subject that some of the jurisdictions
    /// regulate and others do not.
    pub fn verify_cross_jurisdictional_coherence(
        &self,
        statutes: &[Statute],
    ) -> GlobalConsistencyCheck {
        let mut result = GlobalConsistencyCheck {
            total_statutes: statutes.len(),
            ..Default::default()
        };

        // Collect all jurisdictions
        for statute in statutes {
            if let Some(jurisdiction) = &statute.jurisdiction
                && !jurisdiction.is_empty()
            {
                result.jurisdictions.insert(jurisdiction.clone());
            }
        }

        // Check for cross-jurisdictional conflicts
        for i in 0..statutes.len() {
            for j in (i + 1)..statutes.len() {
                let s1 = &statutes[i];
                let s2 = &statutes[j];

                if s1.jurisdiction != s2.jurisdiction
                    && let (Some(j1), Some(j2)) = (&s1.jurisdiction, &s2.jurisdiction)
                    && !j1.is_empty()
                    && !j2.is_empty()
                    && let Some(conflict) = self.detect_cross_jurisdictional_conflict(s1, s2)
                {
                    result.add_conflict(conflict);
                }
            }
        }

        // Check for harmonization gaps
        if self.config.enable_harmonization_suggestions {
            let gaps = self.detect_harmonization_gaps(statutes);
            for gap in gaps {
                result.add_harmonization_gap(gap);
            }
        }

        result
    }

    /// The conflict between two statutes of different jurisdictions, if any
    /// (see [`Self::verify_cross_jurisdictional_coherence`]).
    fn detect_cross_jurisdictional_conflict(
        &self,
        s1: &Statute,
        s2: &Statute,
    ) -> Option<CrossJurisdictionalConflict> {
        if !opposite_effects(&s1.effect, &s2.effect) {
            return None;
        }
        let j1 = s1.jurisdiction.as_deref().unwrap_or("Unknown");
        let j2 = s2.jurisdiction.as_deref().unwrap_or("Unknown");
        let (a, b) = (&s1.effect.description, &s2.effect.description);
        let same_subject = effects_conflict_by_subject(&s1.effect, &s2.effect);
        if !same_subject && text_similarity(a, b) < self.config.similarity_threshold {
            return None;
        }
        let overlap = can_apply_together(s1, s2);
        let (kind, severity, description) = match overlap {
            Decision::No { .. } => return None,
            Decision::Yes { evidence } if same_subject => (
                ConflictType::DirectContradiction,
                SEVERITY_ESTABLISHED,
                format!(
                    "Contradictory requirements on '{a}' between {} ({j1}) and {} ({j2}), which can apply together{}",
                    s1.id,
                    s2.id,
                    evidence.map(|e| format!(": {e}")).unwrap_or_default()
                ),
            ),
            Decision::Yes { .. } => (
                ConflictType::JurisdictionalAmbiguity,
                SEVERITY_UNDECIDED,
                format!(
                    "{UNDECIDED_PREFIX}{} ({j1}) and {} ({j2}) have opposed effects on '{a}' and '{b}'; whether these similar descriptions mean the same subject was not established",
                    s1.id, s2.id
                ),
            ),
            Decision::Undecided { reason } => (
                ConflictType::JurisdictionalAmbiguity,
                SEVERITY_UNDECIDED,
                format!(
                    "{UNDECIDED_PREFIX}{} ({j1}) and {} ({j2}) have opposed effects on '{a}' and '{b}'; whether they can apply together was not established: {reason}",
                    s1.id, s2.id
                ),
            ),
        };
        let mut conflict = CrossJurisdictionalConflict::new(
            vec![s1.id.clone(), s2.id.clone()],
            vec![j1.to_string(), j2.to_string()],
            kind,
            severity,
        )
        .with_description(description);
        if self.config.enable_harmonization_suggestions {
            conflict = conflict.with_harmonization(format!(
                "Consider adopting international standard or mutual recognition agreement between {j1} and {j2}"
            ));
        }
        Some(conflict)
    }

    /// Subjects (effect descriptions, compared by [`matching_key`]) that some
    /// but not all of the jurisdictions of `statutes` regulate, in the order
    /// of their keys.
    fn detect_harmonization_gaps(&self, statutes: &[Statute]) -> Vec<String> {
        let mut jurisdictions: BTreeSet<&str> = BTreeSet::new();
        let mut subjects: BTreeMap<String, (&str, BTreeSet<&str>)> = BTreeMap::new();
        for statute in statutes {
            let Some(jurisdiction) = statute.jurisdiction.as_deref().filter(|j| !j.is_empty())
            else {
                continue;
            };
            jurisdictions.insert(jurisdiction);
            let subject = statute.effect.description.as_str();
            subjects
                .entry(matching_key(subject))
                .or_insert_with(|| (subject, BTreeSet::new()))
                .1
                .insert(jurisdiction);
        }
        subjects
            .values()
            .filter(|(_, regulated)| regulated.len() < jurisdictions.len())
            .map(|(subject, regulated)| {
                let missing: Vec<&str> = jurisdictions.difference(regulated).copied().collect();
                let regulated: Vec<&str> = regulated.iter().copied().collect();
                format!(
                    "Topic '{subject}' is regulated in {} but not in: {}",
                    regulated.join(", "),
                    missing.join(", ")
                )
            })
            .collect()
    }

    /// Assess a statute against a registered treaty, requirement by
    /// requirement (see [`TreatyRule`]).
    ///
    /// # Errors
    ///
    /// [`VerifierError::NotConfigured`] when no treaty with this id is
    /// registered: nothing can be said about compliance with it.
    pub fn try_verify_treaty_compliance(
        &self,
        statute: &Statute,
        treaty_id: &str,
    ) -> Result<TreatyAssessment, VerifierError> {
        let treaty = self.treaties.get(treaty_id).ok_or_else(|| {
            VerifierError::not_configured(format!(
                "treaty {treaty_id:?} (register it with register_treaty)"
            ))
        })?;
        Ok(treaty::assess(statute, treaty))
    }

    /// Verify treaty compliance in the shape of 0.1.6.
    ///
    /// An unregistered treaty gives a non-compliant result with the violation
    /// `Unknown treaty` (nothing was checked); a requirement the procedure
    /// could not decide is listed as a violation `not established`. See
    /// [`try_verify_treaty_compliance`](Self::try_verify_treaty_compliance)
    /// for the three-way outcome.
    pub fn verify_treaty_compliance(
        &self,
        statute: &Statute,
        treaty_id: &str,
    ) -> TreatyComplianceResult {
        let mut result =
            TreatyComplianceResult::new(treaty_id.to_string(), statute.id.clone(), true);
        match self.try_verify_treaty_compliance(statute, treaty_id) {
            Err(_) => result.add_violation(format!(
                "Unknown treaty: {treaty_id} (not registered; nothing was checked)"
            )),
            Ok(assessment) => {
                for outcome in &assessment.outcomes {
                    result.add_article(outcome.article.clone());
                    match &outcome.status {
                        RequirementStatus::Violated { reason } => {
                            result.add_violation(format!("{}: {reason}", outcome.article));
                        }
                        RequirementStatus::Undecided { reason } => {
                            result.add_violation(format!(
                                "{}: not established ({reason})",
                                outcome.article
                            ));
                        }
                        _ => {}
                    }
                }
            }
        }
        result
    }

    /// Analyze cross-border regulation.
    ///
    /// A statute of one jurisdiction has *counterparts* in the other: the
    /// statutes whose effect description is the same after normalisation.
    /// For every statute of either jurisdiction:
    ///
    /// * with no counterpart, its score is 0 and a difference is recorded;
    /// * if any counterpart conflicts with it (effects conflict and both can
    ///   apply together, decided exactly), its score is 0 and the conflict
    ///   is recorded; a counterpart whose conflict is undecided is recorded
    ///   as a difference and scores 0;
    /// * otherwise its score is the highest
    ///   [`statute_similarity`] among its counterparts, and a pair below 1.0
    ///   is recorded as a harmonization opportunity.
    ///
    /// The compatibility score is the mean score over all statutes of both
    /// jurisdictions, in percent, rounded. With no statute of either
    /// jurisdiction it is 0 and a difference says so.
    pub fn analyze_cross_border(
        &self,
        source_jurisdiction: &str,
        target_jurisdiction: &str,
        statutes: &[Statute],
    ) -> CrossBorderAnalysis {
        let mut analysis = CrossBorderAnalysis::new(
            source_jurisdiction.to_string(),
            target_jurisdiction.to_string(),
        );
        let mut source: Vec<&Statute> = Vec::new();
        let mut target: Vec<&Statute> = Vec::new();

        // Categorize statutes
        for statute in statutes {
            if let Some(jurisdiction) = &statute.jurisdiction {
                if jurisdiction == source_jurisdiction {
                    analysis.add_source_statute(statute.id.clone());
                    source.push(statute);
                } else if jurisdiction == target_jurisdiction {
                    analysis.add_target_statute(statute.id.clone());
                    target.push(statute);
                }
            }
        }

        let total = source.len() + target.len();
        if total == 0 {
            analysis.add_difference(format!(
                "no statute of {source_jurisdiction} or {target_jurisdiction} to compare"
            ));
            analysis.compatibility_score = 0;
            return analysis;
        }

        let mut sum = 0.0f64;
        let score_of = |own: &Statute,
                        others: &[&Statute],
                        own_side: &str,
                        other_side: &str,
                        analysis: &mut CrossBorderAnalysis|
         -> f64 {
            let key = matching_key(&own.effect.description);
            let counterparts: Vec<&&Statute> = others
                .iter()
                .filter(|o| matching_key(&o.effect.description) == key)
                .collect();
            if counterparts.is_empty() {
                analysis.add_difference(format!(
                    "{} ({own_side}) regulates '{}' and {other_side} has no counterpart",
                    own.id, own.effect.description
                ));
                analysis.add_harmonization_opportunity(format!(
                    "Consider regulating '{}' in {other_side}",
                    own.effect.description
                ));
                return 0.0;
            }
            let mut best = 0.0f64;
            let mut conflicted = false;
            for other in counterparts {
                if effects_conflict_by_subject(&own.effect, &other.effect) {
                    match crate::checks::logic::can_apply_together(own, other) {
                        crate::checks::logic::Decision::Yes { evidence } => {
                            conflicted = true;
                            analysis.add_difference(format!(
                                "{} ({own_side}) and {} ({other_side}) conflict: {}",
                                own.id,
                                other.id,
                                evidence.unwrap_or_default()
                            ));
                            continue;
                        }
                        crate::checks::logic::Decision::Undecided { reason } => {
                            conflicted = true;
                            analysis.add_difference(format!(
                                "{} ({own_side}) and {} ({other_side}) have conflicting effects and their overlap is undecided: {reason}",
                                own.id, other.id
                            ));
                            continue;
                        }
                        crate::checks::logic::Decision::No { .. } => {}
                    }
                }
                let similarity = statute_similarity(own, other);
                if similarity < 1.0 {
                    analysis.add_harmonization_opportunity(format!(
                        "Align {} ({own_side}) and {} ({other_side}): similarity {similarity:.2}",
                        own.id, other.id
                    ));
                }
                best = best.max(similarity);
            }
            if conflicted { 0.0 } else { best }
        };
        for s in &source {
            sum += score_of(
                s,
                &target,
                source_jurisdiction,
                target_jurisdiction,
                &mut analysis,
            );
        }
        for t in &target {
            sum += score_of(
                t,
                &source,
                target_jurisdiction,
                source_jurisdiction,
                &mut analysis,
            );
        }
        let percent = (sum / total as f64 * 100.0).round().clamp(0.0, 100.0);
        // 0.0..=100.0 by the clamp.
        analysis.compatibility_score = percent as u8;
        analysis
    }

    /// Conflicts between international law and the other statutes: opposed
    /// effects on the same subject (as in
    /// [`Self::verify_cross_jurisdictional_coherence`]) that can apply
    /// together. A statute is international when its jurisdiction contains
    /// the word `UN`, `International` or the words `United Nations`; every
    /// other statute, also one without a jurisdiction, counts as national.
    /// Compliance with a particular treaty is checked by
    /// [`Self::try_verify_treaty_compliance`].
    pub fn check_international_law_conflicts(
        &self,
        statutes: &[Statute],
    ) -> Vec<CrossJurisdictionalConflict> {
        let (international, national): (Vec<&Statute>, Vec<&Statute>) =
            statutes.iter().partition(|s| {
                s.jurisdiction
                    .as_deref()
                    .is_some_and(is_international_jurisdiction)
            });
        let mut conflicts = Vec::new();
        for int_statute in &international {
            for nat_statute in &national {
                if !effects_conflict_by_subject(&int_statute.effect, &nat_statute.effect) {
                    continue;
                }
                let int_jurisdiction = int_statute.jurisdiction.as_deref().unwrap_or("Unknown");
                let nat_jurisdiction = nat_statute.jurisdiction.as_deref().unwrap_or("Unknown");
                let subject = &nat_statute.effect.description;
                let (kind, severity, description) = match can_apply_together(
                    int_statute,
                    nat_statute,
                ) {
                    Decision::No { .. } => continue,
                    Decision::Yes { evidence } => (
                        ConflictType::TreatyViolation,
                        SEVERITY_ESTABLISHED,
                        format!(
                            "National law {} conflicts with international law {} on '{subject}'{}",
                            nat_statute.id,
                            int_statute.id,
                            evidence.map(|e| format!(": {e}")).unwrap_or_default()
                        ),
                    ),
                    Decision::Undecided { reason } => (
                        ConflictType::JurisdictionalAmbiguity,
                        SEVERITY_UNDECIDED,
                        format!(
                            "{UNDECIDED_PREFIX}national law {} and international law {} have opposed effects on '{subject}'; whether they can apply together was not established: {reason}",
                            nat_statute.id, int_statute.id
                        ),
                    ),
                };
                conflicts.push(
                    CrossJurisdictionalConflict::new(
                        vec![int_statute.id.clone(), nat_statute.id.clone()],
                        vec![int_jurisdiction.to_string(), nat_jurisdiction.to_string()],
                        kind,
                        severity,
                    )
                    .with_description(description)
                    .with_harmonization(format!(
                        "National law should be amended to comply with international obligations under {int_jurisdiction}"
                    )),
                );
            }
        }
        conflicts
    }

    /// Generate cross-domain verification report
    pub fn generate_report(&self, check: &GlobalConsistencyCheck) -> String {
        let mut report = String::new();

        report.push_str("# Cross-Domain Verification Report\n\n");
        report.push_str("## Overview\n\n");
        report.push_str(&format!(
            "- **Total Statutes Analyzed**: {}\n",
            check.total_statutes
        ));
        report.push_str(&format!(
            "- **Jurisdictions Covered**: {}\n",
            check.jurisdictions.len()
        ));
        report.push_str(&format!(
            "- **Global Consistency Score**: {}%\n\n",
            check.consistency_score
        ));

        if !check.conflicts.is_empty() {
            report.push_str("## Cross-Jurisdictional Conflicts\n\n");
            for conflict in &check.conflicts {
                report.push_str(&format!(
                    "### {} (Severity: {})\n",
                    conflict.conflict_type, conflict.severity
                ));
                report.push_str(&format!(
                    "- **Jurisdictions**: {}\n",
                    conflict.jurisdictions.join(", ")
                ));
                report.push_str(&format!(
                    "- **Statutes**: {}\n",
                    conflict.statute_ids.join(", ")
                ));
                if !conflict.description.is_empty() {
                    report.push_str(&format!("- **Description**: {}\n", conflict.description));
                }
                if let Some(ref suggestion) = conflict.harmonization_suggestion {
                    report.push_str(&format!("- **Harmonization**: {}\n", suggestion));
                }
                report.push('\n');
            }
        }

        if !check.harmonization_gaps.is_empty() {
            report.push_str("## Harmonization Gaps\n\n");
            for gap in &check.harmonization_gaps {
                report.push_str(&format!("- {}\n", gap));
            }
            report.push('\n');
        }

        if !check.treaty_issues.is_empty() {
            report.push_str("## Treaty Compliance Issues\n\n");
            for issue in &check.treaty_issues {
                report.push_str(&format!("- {}\n", issue));
            }
            report.push('\n');
        }

        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    #[test]
    fn test_cross_domain_config_default() {
        let config = CrossDomainConfig::default();
        assert!(config.enable_treaty_compliance);
        assert!(config.enable_international_conflicts);
        assert!(config.enable_cross_border);
        assert_eq!(config.similarity_threshold, 0.7);
    }

    #[test]
    fn test_jurisdiction_level_ordering() {
        assert!(JurisdictionLevel::International < JurisdictionLevel::Regional);
        assert!(JurisdictionLevel::Regional < JurisdictionLevel::National);
        assert!(JurisdictionLevel::National < JurisdictionLevel::State);
        assert!(JurisdictionLevel::State < JurisdictionLevel::Local);
    }

    #[test]
    fn test_jurisdiction_level_display() {
        assert_eq!(
            JurisdictionLevel::International.to_string(),
            "International"
        );
        assert_eq!(JurisdictionLevel::Regional.to_string(), "Regional");
        assert_eq!(JurisdictionLevel::National.to_string(), "National");
    }

    #[test]
    fn test_cross_jurisdictional_conflict_creation() {
        let conflict = CrossJurisdictionalConflict::new(
            vec!["S1".to_string(), "S2".to_string()],
            vec!["US".to_string(), "EU".to_string()],
            ConflictType::DirectContradiction,
            80,
        );

        assert_eq!(conflict.statute_ids.len(), 2);
        assert_eq!(conflict.jurisdictions.len(), 2);
        assert_eq!(conflict.severity, 80);
    }

    #[test]
    fn test_conflict_type_display() {
        assert_eq!(
            ConflictType::DirectContradiction.to_string(),
            "Direct Contradiction"
        );
        assert_eq!(
            ConflictType::TreatyViolation.to_string(),
            "Treaty Violation"
        );
        assert_eq!(
            ConflictType::HarmonizationGap.to_string(),
            "Harmonization Gap"
        );
    }

    #[test]
    fn test_treaty_compliance_result_creation() {
        let result = TreatyComplianceResult::new("GDPR".to_string(), "DATA-2026".to_string(), true);

        assert_eq!(result.treaty_id, "GDPR");
        assert_eq!(result.statute_id, "DATA-2026");
        assert!(result.is_compliant);
        assert_eq!(result.compliance_score, 100);
    }

    #[test]
    fn test_treaty_compliance_add_violation() {
        let mut result =
            TreatyComplianceResult::new("GDPR".to_string(), "DATA-2026".to_string(), true);

        result.add_violation("Missing consent requirement".to_string());
        assert!(!result.is_compliant);
        assert_eq!(result.violations.len(), 1);
        assert_eq!(result.compliance_score, 80);
    }

    #[test]
    fn test_cross_border_analysis_creation() {
        let analysis = CrossBorderAnalysis::new("US".to_string(), "EU".to_string());
        assert_eq!(analysis.source_jurisdiction, "US");
        assert_eq!(analysis.target_jurisdiction, "EU");
        assert_eq!(analysis.compatibility_score, 50);
    }

    #[test]
    fn test_cross_border_analysis_add_difference() {
        let mut analysis = CrossBorderAnalysis::new("US".to_string(), "EU".to_string());
        analysis.add_difference("Different privacy standards".to_string());

        assert_eq!(analysis.differences.len(), 1);
        assert_eq!(analysis.compatibility_score, 40);
    }

    #[test]
    fn test_global_consistency_check_default() {
        let check = GlobalConsistencyCheck::default();
        assert_eq!(check.total_statutes, 0);
        assert_eq!(check.consistency_score, 100);
        assert!(check.conflicts.is_empty());
    }

    #[test]
    fn test_global_consistency_add_conflict() {
        let mut check = GlobalConsistencyCheck::default();
        let conflict = CrossJurisdictionalConflict::new(
            vec!["S1".to_string()],
            vec!["US".to_string()],
            ConflictType::DirectContradiction,
            70,
        );

        check.add_conflict(conflict);
        assert_eq!(check.conflicts.len(), 1);
        assert_eq!(check.consistency_score, 95);
    }

    #[test]
    fn test_cross_domain_verifier_creation() {
        let config = CrossDomainConfig::default();
        let verifier = CrossDomainVerifier::new(config);
        // No treaty is built in: the table of 0.1.6 only matched keywords.
        assert!(verifier.treaties.is_empty());
    }

    #[test]
    fn test_verify_cross_jurisdictional_coherence_empty() {
        let config = CrossDomainConfig::default();
        let verifier = CrossDomainVerifier::new(config);

        let statutes = vec![];
        let result = verifier.verify_cross_jurisdictional_coherence(&statutes);

        assert_eq!(result.total_statutes, 0);
        assert_eq!(result.jurisdictions.len(), 0);
        assert_eq!(result.consistency_score, 100);
    }

    #[test]
    fn test_verify_cross_jurisdictional_coherence_no_conflicts() {
        let config = CrossDomainConfig::default();
        let verifier = CrossDomainVerifier::new(config);

        let statutes = vec![
            Statute::new(
                "US-LAW-1",
                "Data Protection",
                Effect::new(EffectType::Obligation, "Protect data"),
            )
            .with_jurisdiction("US"),
            Statute::new(
                "EU-LAW-1",
                "Consumer Rights",
                Effect::new(EffectType::Grant, "Consumer protections"),
            )
            .with_jurisdiction("EU"),
        ];

        let result = verifier.verify_cross_jurisdictional_coherence(&statutes);
        assert_eq!(result.total_statutes, 2);
        assert_eq!(result.jurisdictions.len(), 2);
    }

    #[test]
    fn test_verify_treaty_compliance_unknown_treaty() {
        let config = CrossDomainConfig::default();
        let verifier = CrossDomainVerifier::new(config);

        let statute = Statute::new(
            "TEST-1",
            "Test Law",
            Effect::new(EffectType::Grant, "Test effect"),
        );

        let result = verifier.verify_treaty_compliance(&statute, "UNKNOWN_TREATY");
        assert!(!result.is_compliant);
        assert!(!result.violations.is_empty());
        assert!(
            verifier
                .try_verify_treaty_compliance(&statute, "UNKNOWN_TREATY")
                .is_err_and(|e| e.is_not_configured())
        );
    }

    #[test]
    fn test_analyze_cross_border() {
        let config = CrossDomainConfig::default();
        let verifier = CrossDomainVerifier::new(config);

        let statutes = vec![
            Statute::new(
                "US-1",
                "Law A",
                Effect::new(EffectType::Obligation, "US requirement"),
            )
            .with_jurisdiction("US"),
            Statute::new(
                "EU-1",
                "Law B",
                Effect::new(EffectType::Obligation, "EU requirement"),
            )
            .with_jurisdiction("EU"),
        ];

        let analysis = verifier.analyze_cross_border("US", "EU", &statutes);
        assert_eq!(analysis.source_statutes.len(), 1);
        assert_eq!(analysis.target_statutes.len(), 1);
        // Different subject matter: neither statute has a counterpart.
        assert_eq!(analysis.compatibility_score, 0);
        assert_eq!(analysis.differences.len(), 2);
    }

    #[test]
    fn test_check_international_law_conflicts_no_conflicts() {
        let config = CrossDomainConfig::default();
        let verifier = CrossDomainVerifier::new(config);

        let statutes = vec![
            Statute::new(
                "UN-1",
                "International Law",
                Effect::new(EffectType::Obligation, "International requirement"),
            )
            .with_jurisdiction("UN International"),
        ];

        let conflicts = verifier.check_international_law_conflicts(&statutes);
        assert!(conflicts.is_empty());
    }

    #[test]
    fn test_generate_report() {
        let config = CrossDomainConfig::default();
        let verifier = CrossDomainVerifier::new(config);

        let mut check = GlobalConsistencyCheck {
            total_statutes: 10,
            ..Default::default()
        };
        check.jurisdictions.insert("US".to_string());
        check.jurisdictions.insert("EU".to_string());

        let report = verifier.generate_report(&check);
        assert!(report.contains("Cross-Domain Verification Report"));
        assert!(report.contains("**Total Statutes Analyzed**: 10"));
        assert!(report.contains("**Jurisdictions Covered**: 2"));
    }
}
