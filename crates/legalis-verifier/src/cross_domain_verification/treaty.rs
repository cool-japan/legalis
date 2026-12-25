//! Treaty instruments as checkable rules over the statute model.
//!
//! A treaty is only as good as its encoding. This crate ships none: the
//! caller registers each instrument they want to check against
//! ([`CrossDomainVerifier::register_treaty`](super::CrossDomainVerifier::register_treaty))
//! as a list of requirements, each with a scope (which statutes it concerns)
//! and a rule over the statute's own structure. Each rule is decided exactly:
//!
//! * [`TreatyRule::ForbidEffectType`] and [`TreatyRule::RequireNoDiscretion`]
//!   and [`TreatyRule::RequireEffectParameter`] read the statute's effect;
//! * [`TreatyRule::RequireApplicabilityEntails`] states a minimum standard:
//!   every context in which the statute applies satisfies the condition
//!   (entailment, [`crate::checks::logic::entails`]);
//! * [`TreatyRule::ForbidApplicabilityOverlap`] states a prohibition: the
//!   statute never applies in a context that satisfies the condition
//!   ([`crate::checks::logic::can_apply_together`]).
//!
//! A requirement the procedure cannot decide is [`RequirementStatus::Undecided`]
//! and counts against compliance; it is never read as satisfied. A statute
//! outside a requirement's scope is [`RequirementStatus::NotApplicable`].

use crate::checks::logic::{Decision, can_apply_together, entails, tautology};
use crate::quantum_verification::grover::applicability_condition;
use legalis_core::text::normalize::matching_key;
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Which statutes a treaty requirement concerns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TreatyScope {
    /// Every statute.
    AllStatutes,
    /// Statutes with this effect type.
    EffectType(EffectType),
    /// Statutes whose effect description contains this text (compared after
    /// normalisation: case, width and diacritics).
    EffectDescriptionContains(String),
    /// Statutes that apply to this entity type (normalised comparison).
    AppliesTo(String),
    /// Statutes of this jurisdiction.
    Jurisdiction(String),
}

impl TreatyScope {
    /// Whether the statute is in scope.
    #[must_use]
    pub fn covers(&self, statute: &Statute) -> bool {
        match self {
            Self::AllStatutes => true,
            Self::EffectType(t) => statute.effect.effect_type == *t,
            Self::EffectDescriptionContains(text) => {
                matching_key(&statute.effect.description).contains(&matching_key(text))
            }
            Self::AppliesTo(entity) => {
                let key = matching_key(entity);
                statute.applies_to.iter().any(|e| matching_key(e) == key)
            }
            Self::Jurisdiction(j) => statute.jurisdiction.as_deref() == Some(j.as_str()),
        }
    }
}

/// What a treaty requires of the statutes in scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TreatyRule {
    /// The statute's effect must not have this type.
    ForbidEffectType(EffectType),
    /// The statute's effect must carry this parameter (with this value, when
    /// one is given).
    RequireEffectParameter {
        /// The parameter key.
        key: String,
        /// The required value; any value when `None`.
        value: Option<String>,
    },
    /// The statute must not leave a decision to discretion.
    RequireNoDiscretion,
    /// Wherever the statute applies, this condition holds (a minimum
    /// standard, for example a minimum age).
    RequireApplicabilityEntails(Condition),
    /// The statute never applies where this condition holds (a prohibition,
    /// for example of a distinction on a protected attribute).
    ForbidApplicabilityOverlap(Condition),
}

/// One requirement of a treaty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreatyRequirement {
    /// The article (or other reference) the requirement comes from.
    pub article: String,
    /// What the article requires, in words.
    pub description: String,
    /// The statutes it concerns.
    pub scope: TreatyScope,
    /// What it requires of them.
    pub rule: TreatyRule,
}

impl TreatyRequirement {
    /// A requirement.
    #[must_use]
    pub fn new(
        article: impl Into<String>,
        description: impl Into<String>,
        scope: TreatyScope,
        rule: TreatyRule,
    ) -> Self {
        Self {
            article: article.into(),
            description: description.into(),
            scope,
            rule,
        }
    }
}

/// A treaty or convention as a list of requirements.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreatyInstrument {
    /// The identifier statutes are checked against.
    pub id: String,
    /// The requirements.
    pub requirements: Vec<TreatyRequirement>,
}

impl TreatyInstrument {
    /// A treaty instrument.
    #[must_use]
    pub fn new(id: impl Into<String>, requirements: Vec<TreatyRequirement>) -> Self {
        Self {
            id: id.into(),
            requirements,
        }
    }
}

/// The outcome for one requirement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum RequirementStatus {
    /// The statute is out of the requirement's scope.
    NotApplicable,
    /// The statute meets the requirement.
    Satisfied,
    /// The statute does not meet the requirement.
    Violated {
        /// Why.
        reason: String,
    },
    /// The procedure could not decide.
    Undecided {
        /// Why.
        reason: String,
    },
}

/// The assessment of one requirement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RequirementOutcome {
    /// The article of the requirement.
    pub article: String,
    /// The outcome.
    pub status: RequirementStatus,
}

/// The assessment of a statute against a treaty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TreatyAssessment {
    /// The treaty.
    pub treaty_id: String,
    /// The statute.
    pub statute_id: String,
    /// One outcome per requirement, in the treaty's order.
    pub outcomes: Vec<RequirementOutcome>,
}

impl TreatyAssessment {
    /// Whether no requirement is violated and none is undecided.
    #[must_use]
    pub fn is_compliant(&self) -> bool {
        self.outcomes.iter().all(|o| {
            matches!(
                o.status,
                RequirementStatus::Satisfied | RequirementStatus::NotApplicable
            )
        })
    }

    /// The violations, as `article: reason`.
    #[must_use]
    pub fn violations(&self) -> Vec<String> {
        self.collect(|s| match s {
            RequirementStatus::Violated { reason } => Some(reason),
            _ => None,
        })
    }

    /// The requirements that could not be decided, as `article: reason`.
    #[must_use]
    pub fn undecided(&self) -> Vec<String> {
        self.collect(|s| match s {
            RequirementStatus::Undecided { reason } => Some(reason),
            _ => None,
        })
    }

    fn collect(&self, pick: impl Fn(&RequirementStatus) -> Option<&String>) -> Vec<String> {
        self.outcomes
            .iter()
            .filter_map(|o| pick(&o.status).map(|r| format!("{}: {r}", o.article)))
            .collect()
    }
}

/// Whether every context in which `statute` applies (apart from its period
/// of validity) satisfies `condition`.
fn entails_applicability(statute: &Statute, condition: &Condition) -> Decision {
    match applicability_condition(statute) {
        Some(applies) => entails(&applies, condition),
        None => tautology(condition),
    }
}

fn has_parameter(effect: &Effect, key: &str, value: Option<&str>) -> bool {
    match effect.parameters.get(key) {
        Some(found) => value.is_none_or(|v| v == found),
        None => false,
    }
}

/// Assess one requirement.
fn assess_requirement(statute: &Statute, requirement: &TreatyRequirement) -> RequirementStatus {
    if !requirement.scope.covers(statute) {
        return RequirementStatus::NotApplicable;
    }
    let violated = |reason: String| RequirementStatus::Violated { reason };
    match &requirement.rule {
        TreatyRule::ForbidEffectType(t) => {
            if statute.effect.effect_type == *t {
                violated(format!("the effect has the forbidden type {t:?}"))
            } else {
                RequirementStatus::Satisfied
            }
        }
        TreatyRule::RequireEffectParameter { key, value } => {
            if has_parameter(&statute.effect, key, value.as_deref()) {
                RequirementStatus::Satisfied
            } else {
                violated(match value {
                    Some(v) => format!("the effect lacks the parameter {key}={v}"),
                    None => format!("the effect lacks the parameter {key}"),
                })
            }
        }
        TreatyRule::RequireNoDiscretion => {
            if statute.discretion_logic.is_none() {
                RequirementStatus::Satisfied
            } else {
                violated("the statute leaves a decision to discretion".to_string())
            }
        }
        TreatyRule::RequireApplicabilityEntails(minimum) => {
            match entails_applicability(statute, minimum) {
                Decision::Yes { .. } => RequirementStatus::Satisfied,
                Decision::No { evidence } => violated(format!(
                    "the statute applies where [{minimum}] does not hold{}",
                    evidence
                        .map(|e| format!(" (for example: {e})"))
                        .unwrap_or_default()
                )),
                Decision::Undecided { reason } => RequirementStatus::Undecided { reason },
            }
        }
        TreatyRule::ForbidApplicabilityOverlap(forbidden) => {
            let carrier = Statute::new(
                "legalis-verifier/treaty-condition",
                "treaty condition",
                Effect::new(EffectType::Custom, "treaty condition"),
            )
            .with_precondition(forbidden.clone());
            match can_apply_together(statute, &carrier) {
                Decision::No { .. } => RequirementStatus::Satisfied,
                Decision::Yes { evidence } => violated(format!(
                    "the statute applies where [{forbidden}] holds{}",
                    evidence
                        .map(|e| format!(" (for example: {e})"))
                        .unwrap_or_default()
                )),
                Decision::Undecided { reason } => RequirementStatus::Undecided { reason },
            }
        }
    }
}

/// Assess a statute against every requirement of a treaty.
pub(super) fn assess(statute: &Statute, treaty: &TreatyInstrument) -> TreatyAssessment {
    TreatyAssessment {
        treaty_id: treaty.id.clone(),
        statute_id: statute.id.clone(),
        outcomes: treaty
            .requirements
            .iter()
            .map(|r| RequirementOutcome {
                article: r.article.clone(),
                status: assess_requirement(statute, r),
            })
            .collect(),
    }
}
