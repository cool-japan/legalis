//! Constitutional principles as predicates over the statute model.
//!
//! Each [`PrincipleCheck`] is a documented rule over what a [`Statute`]
//! records: its conditions (every node of every precondition and exception),
//! its effect type and effect parameters, its discretion logic and its dates.
//! A rule answers [`PrincipleFinding::Complies`],
//! [`PrincipleFinding::Violates`] with the reasons, or
//! [`PrincipleFinding::NotChecked`] when the statute model does not record
//! what the principle needs. Nothing is reported as complying without a rule
//! that says so.
//!
//! | Check | Rule |
//! |---|---|
//! | `NoDiscrimination`, `EqualityCheck`, `EqualProtection` | A statute must not read a protected characteristic ([`PROTECTED_CHARACTERISTICS`]) in any condition unless its effect names a [`JUSTIFICATION_PARAMETER`]. |
//! | `RequiresProcedure`, `DueProcess` | An adverse effect (`Revoke`, or any effect with a [`SANCTION_PARAMETER`]) needs discretion logic or one of [`PROCEDURE_PARAMETERS`]. |
//! | `ProceduralDueProcess` | An adverse effect needs a [`NOTICE_PARAMETER`] and a `hearing` or `appeal` parameter. |
//! | `NoRetroactivity` | A restrictive effect (`Prohibition`, `Obligation`, `Revoke` or a sanction) must not be marked [`RETROACTIVE_PARAMETER`], must not have an [`APPLICATION_DATE_PARAMETER`] before its effective date, and must not take effect before it was enacted. |
//! | `PrivacyImpact` | A statute that reads special-category personal data ([`SPECIAL_CATEGORY_DATA`]) must name a [`LEGAL_BASIS_PARAMETER`]. |
//! | `Proportionality`, `Accessibility`, `FreedomOfExpression`, `PropertyRights`, `Custom` | Not decided from the model (they need a weighing of aims and means or facts the model does not record): `NotChecked`, unless the application registers a predicate for the principle with [`StatuteVerifier::with_principle_predicate`](crate::StatuteVerifier::with_principle_predicate). |
//!
//! Attribute keys are compared by words: a key is lower-cased and split at
//! every character that is not a letter or a digit, and a listed term
//! matches when its words occur consecutively (`applicant_gender` and
//! `Gender` match `gender`; `racetrack_licence` does not match `race`).

use super::walk::{for_each_node, statute_roots};
use crate::PrincipleCheck;
use legalis_core::{Condition, EffectType, Statute};
use std::collections::BTreeSet;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;

/// Effect parameter that states why a statute may read a protected
/// characteristic.
pub const JUSTIFICATION_PARAMETER: &str = "justification";
/// Effect parameters any one of which names a procedure for an adverse
/// effect.
pub const PROCEDURE_PARAMETERS: [&str; 4] = ["procedure", "appeal", "hearing", "review"];
/// Effect parameter that names the notice given before an adverse effect.
pub const NOTICE_PARAMETER: &str = "notice";
/// Effect parameter that marks an effect as a sanction (a penalty, fine or
/// other punitive measure).
pub const SANCTION_PARAMETER: &str = "sanction";
/// Effect parameter that marks an effect as applying retroactively
/// (`true` / `yes` / `1` or `false` / `no` / `0`).
pub const RETROACTIVE_PARAMETER: &str = "retroactive";
/// Effect parameter with the first date (`YYYY-MM-DD`) the effect applies to.
pub const APPLICATION_DATE_PARAMETER: &str = "application_date";
/// Effect parameter that names the legal basis for processing
/// special-category personal data.
pub const LEGAL_BASIS_PARAMETER: &str = "legal_basis";

/// Characteristics on which a statute must not condition without a stated
/// justification.
pub const PROTECTED_CHARACTERISTICS: [&str; 16] = [
    "race",
    "racial_origin",
    "ethnicity",
    "ethnic_origin",
    "colour",
    "color",
    "religion",
    "belief",
    "sex",
    "gender",
    "sexual_orientation",
    "national_origin",
    "nationality",
    "disability",
    "political_opinion",
    "caste",
];

/// Special categories of personal data (in the sense of GDPR article 9 and
/// comparable laws).
pub const SPECIAL_CATEGORY_DATA: [&str; 14] = [
    "health",
    "medical",
    "genetic",
    "biometric",
    "sexual_orientation",
    "sex_life",
    "religion",
    "belief",
    "political_opinion",
    "trade_union",
    "racial_origin",
    "ethnic_origin",
    "ethnicity",
    "criminal_record",
];

/// The answer of a principle rule for one statute.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrincipleFinding {
    /// The statute satisfies the rule.
    Complies,
    /// The statute breaks the rule.
    Violates {
        /// Why, one entry per problem found.
        reasons: Vec<String>,
    },
    /// The rule cannot be decided from what the statute model records.
    NotChecked {
        /// What is missing.
        reason: String,
    },
}

impl PrincipleFinding {
    /// Whether the statute was shown to comply.
    #[must_use]
    pub fn complies(&self) -> bool {
        matches!(self, Self::Complies)
    }
}

/// A predicate an application registers for a principle that the built-in
/// rules do not decide (or to replace a built-in rule).
pub type PrinciplePredicate =
    Arc<dyn Fn(&Statute) -> PrincipleFinding + Send + Sync + UnwindSafe + RefUnwindSafe>;

fn words(key: &str) -> Vec<String> {
    key.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether the words of `key` contain the words of `term` consecutively.
#[must_use]
pub fn key_mentions(key: &str, term: &str) -> bool {
    let key_words = words(key);
    let term_words = words(term);
    !term_words.is_empty()
        && key_words
            .windows(term_words.len())
            .any(|window| window == term_words.as_slice())
}

/// Every attribute key a statute's conditions read (sorted).
#[must_use]
pub fn attribute_keys(statute: &Statute) -> Vec<String> {
    let mut keys = BTreeSet::new();
    for_each_node(statute_roots(statute), |node| match node {
        Condition::HasAttribute { key } | Condition::AttributeEquals { key, .. } => {
            keys.insert(key.clone());
        }
        Condition::SetMembership { attribute, .. }
        | Condition::Pattern { attribute, .. }
        | Condition::Fuzzy { attribute, .. } => {
            keys.insert(attribute.clone());
        }
        Condition::Threshold { attributes, .. } => {
            keys.extend(attributes.iter().map(|(k, _)| k.clone()));
        }
        _ => {}
    });
    keys.into_iter().collect()
}

fn keys_mentioning(statute: &Statute, terms: &[&str]) -> Vec<String> {
    attribute_keys(statute)
        .into_iter()
        .filter(|k| terms.iter().any(|t| key_mentions(k, t)))
        .collect()
}

fn parameter<'a>(statute: &'a Statute, name: &str) -> Option<&'a str> {
    statute
        .effect
        .parameters
        .get(name)
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
}

/// A yes / no parameter: `Ok(None)` when absent.
fn flag(statute: &Statute, name: &str) -> Result<Option<bool>, String> {
    match parameter(statute, name).map(str::to_lowercase).as_deref() {
        None => Ok(None),
        Some("true" | "yes" | "1") => Ok(Some(true)),
        Some("false" | "no" | "0") => Ok(Some(false)),
        Some(other) => Err(format!(
            "effect parameter '{name}' has the value '{other}', which is neither yes nor no"
        )),
    }
}

/// A sanction is marked by a [`SANCTION_PARAMETER`] that is present and not
/// a "no".
fn is_sanction(statute: &Statute) -> bool {
    match flag(statute, SANCTION_PARAMETER) {
        Ok(Some(value)) => value,
        Ok(None) => false,
        // A free-text sanction ("fine of 100 EUR") is a sanction.
        Err(_) => true,
    }
}

fn is_adverse(statute: &Statute) -> bool {
    statute.effect.effect_type == EffectType::Revoke || is_sanction(statute)
}

fn is_restrictive(statute: &Statute) -> bool {
    matches!(
        statute.effect.effect_type,
        EffectType::Prohibition | EffectType::Obligation | EffectType::Revoke
    ) || is_sanction(statute)
}

fn finding(reasons: Vec<String>) -> PrincipleFinding {
    if reasons.is_empty() {
        PrincipleFinding::Complies
    } else {
        PrincipleFinding::Violates { reasons }
    }
}

/// Equal treatment: no protected characteristic without a justification.
#[must_use]
pub fn equal_treatment(statute: &Statute) -> PrincipleFinding {
    if parameter(statute, JUSTIFICATION_PARAMETER).is_some() {
        return PrincipleFinding::Complies;
    }
    finding(
        keys_mentioning(statute, &PROTECTED_CHARACTERISTICS)
            .into_iter()
            .map(|k| {
                format!(
                    "condition on the protected characteristic '{k}' without a stated justification"
                )
            })
            .collect(),
    )
}

/// Due process: an adverse effect needs discretion or a named procedure.
#[must_use]
pub fn due_process(statute: &Statute) -> PrincipleFinding {
    if !is_adverse(statute)
        || statute.discretion_logic.is_some()
        || PROCEDURE_PARAMETERS
            .iter()
            .any(|p| parameter(statute, p).is_some())
    {
        return PrincipleFinding::Complies;
    }
    finding(vec![format!(
        "adverse effect ({:?}) without discretion logic or a procedure ({})",
        statute.effect.effect_type,
        PROCEDURE_PARAMETERS.join(", ")
    )])
}

/// Procedural due process: an adverse effect needs notice and a hearing or
/// an appeal.
#[must_use]
pub fn procedural_due_process(statute: &Statute) -> PrincipleFinding {
    if !is_adverse(statute) {
        return PrincipleFinding::Complies;
    }
    let mut reasons = Vec::new();
    if parameter(statute, NOTICE_PARAMETER).is_none() {
        reasons.push("adverse effect without notice".to_string());
    }
    if parameter(statute, "hearing").is_none() && parameter(statute, "appeal").is_none() {
        reasons.push("adverse effect without a hearing or an appeal".to_string());
    }
    finding(reasons)
}

/// Non-retroactivity of restrictive effects.
#[must_use]
pub fn non_retroactivity(statute: &Statute) -> PrincipleFinding {
    let validity = &statute.temporal_validity;
    let mut reasons = Vec::new();
    if let (Some(enacted), Some(effective)) = (validity.enacted_at, validity.effective_date)
        && effective < enacted.date_naive()
    {
        reasons.push(format!(
            "takes effect on {effective}, before its enactment on {}",
            enacted.date_naive()
        ));
    }
    if !is_restrictive(statute) {
        return finding(reasons);
    }
    match flag(statute, RETROACTIVE_PARAMETER) {
        Ok(Some(true)) => reasons.push(format!(
            "restrictive effect ({:?}) marked as retroactive",
            statute.effect.effect_type
        )),
        Ok(_) => {}
        Err(reason) => return PrincipleFinding::NotChecked { reason },
    }
    if let Some(text) = parameter(statute, APPLICATION_DATE_PARAMETER) {
        match chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") {
            Ok(applies_from) => {
                if let Some(effective) = validity.effective_date
                    && applies_from < effective
                {
                    reasons.push(format!(
                        "restrictive effect applies from {applies_from}, before the effective date {effective}"
                    ));
                }
            }
            Err(_) => {
                return PrincipleFinding::NotChecked {
                    reason: format!(
                        "effect parameter '{APPLICATION_DATE_PARAMETER}' is not a date (YYYY-MM-DD): '{text}'"
                    ),
                };
            }
        }
    }
    finding(reasons)
}

/// Privacy: special-category data needs a named legal basis.
#[must_use]
pub fn privacy_legal_basis(statute: &Statute) -> PrincipleFinding {
    if parameter(statute, LEGAL_BASIS_PARAMETER).is_some() {
        return PrincipleFinding::Complies;
    }
    finding(
        keys_mentioning(statute, &SPECIAL_CATEGORY_DATA)
            .into_iter()
            .map(|k| format!("reads special-category personal data '{k}' without a legal basis"))
            .collect(),
    )
}

/// The built-in rule for `check` (see the [module documentation](self)).
#[must_use]
pub fn assess_principle(statute: &Statute, check: &PrincipleCheck) -> PrincipleFinding {
    let judgement = |what: &str| PrincipleFinding::NotChecked {
        reason: format!(
            "{what} needs a legal judgement that the statute model does not record; register a predicate for this principle"
        ),
    };
    match check {
        PrincipleCheck::NoDiscrimination
        | PrincipleCheck::EqualityCheck
        | PrincipleCheck::EqualProtection => equal_treatment(statute),
        PrincipleCheck::RequiresProcedure | PrincipleCheck::DueProcess => due_process(statute),
        PrincipleCheck::ProceduralDueProcess => procedural_due_process(statute),
        PrincipleCheck::NoRetroactivity => non_retroactivity(statute),
        PrincipleCheck::PrivacyImpact => privacy_legal_basis(statute),
        PrincipleCheck::Proportionality => judgement("proportionality"),
        PrincipleCheck::Accessibility => judgement("accessibility"),
        PrincipleCheck::FreedomOfExpression => judgement("freedom of expression"),
        PrincipleCheck::PropertyRights => judgement("the protection of property"),
        PrincipleCheck::Custom { description } => PrincipleFinding::NotChecked {
            reason: format!("custom principle '{description}' has no registered predicate"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Effect, TemporalValidity};

    fn statute(effect: EffectType) -> Statute {
        Statute::new("s", "S", Effect::new(effect, "thing"))
    }

    fn with_param(mut s: Statute, k: &str, v: &str) -> Statute {
        s.effect.parameters.insert(k.to_string(), v.to_string());
        s
    }

    #[test]
    fn keys_are_compared_by_words() {
        assert!(key_mentions("applicant_gender", "gender"));
        assert!(key_mentions("Gender", "gender"));
        assert!(key_mentions("national-origin.code", "national_origin"));
        assert!(!key_mentions("racetrack_licence", "race"));
        assert!(!key_mentions("origin", "national_origin"));
    }

    #[test]
    fn equal_treatment_counter_examples() {
        let nested =
            statute(EffectType::Grant).with_precondition(Condition::Not(Box::new(Condition::Or(
                Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
                Box::new(Condition::SetMembership {
                    attribute: "religion".to_string(),
                    values: vec!["a".to_string()],
                    negated: false,
                }),
            ))));
        assert!(matches!(
            equal_treatment(&nested),
            PrincipleFinding::Violates { .. }
        ));
        let justified = with_param(nested, JUSTIFICATION_PARAMETER, "positive action, art. 5");
        assert!(equal_treatment(&justified).complies());
        let neutral = statute(EffectType::Grant).with_precondition(Condition::HasAttribute {
            key: "racetrack_licence".to_string(),
        });
        assert!(equal_treatment(&neutral).complies());
    }

    #[test]
    fn due_process_counter_examples() {
        assert!(!due_process(&statute(EffectType::Revoke)).complies());
        assert!(
            due_process(&with_param(statute(EffectType::Revoke), "appeal", "court")).complies()
        );
        assert!(due_process(&statute(EffectType::Prohibition)).complies());
        assert!(
            !due_process(&with_param(
                statute(EffectType::Prohibition),
                "sanction",
                "fine"
            ))
            .complies()
        );
        assert!(
            due_process(&with_param(
                statute(EffectType::Prohibition),
                "sanction",
                "no"
            ))
            .complies()
        );
        assert!(due_process(&statute(EffectType::Grant)).complies());
    }

    #[test]
    fn procedural_due_process_needs_notice_and_hearing() {
        let revoke = with_param(statute(EffectType::Revoke), "appeal", "court");
        match procedural_due_process(&revoke) {
            PrincipleFinding::Violates { reasons } => assert_eq!(reasons.len(), 1),
            other => panic!("{other:?}"),
        }
        assert!(
            procedural_due_process(&with_param(revoke, NOTICE_PARAMETER, "30 days")).complies()
        );
    }

    #[test]
    fn retroactivity_counter_examples() {
        let mut s = statute(EffectType::Prohibition);
        s.temporal_validity = TemporalValidity {
            effective_date: chrono::NaiveDate::from_ymd_opt(2025, 1, 1),
            ..TemporalValidity::default()
        };
        assert!(non_retroactivity(&s).complies());
        assert!(
            !non_retroactivity(&with_param(s.clone(), RETROACTIVE_PARAMETER, "yes")).complies()
        );
        assert!(
            !non_retroactivity(&with_param(
                s.clone(),
                APPLICATION_DATE_PARAMETER,
                "2024-06-01"
            ))
            .complies()
        );
        assert!(matches!(
            non_retroactivity(&with_param(s.clone(), APPLICATION_DATE_PARAMETER, "soon")),
            PrincipleFinding::NotChecked { .. }
        ));
        // A grant may apply retroactively.
        let mut g = with_param(statute(EffectType::Grant), RETROACTIVE_PARAMETER, "yes");
        g.temporal_validity = s.temporal_validity.clone();
        assert!(non_retroactivity(&g).complies());
    }

    #[test]
    fn privacy_counter_examples() {
        let s = statute(EffectType::Grant).with_precondition(Condition::HasAttribute {
            key: "medical_record".to_string(),
        });
        assert!(!privacy_legal_basis(&s).complies());
        assert!(
            privacy_legal_basis(&with_param(s, LEGAL_BASIS_PARAMETER, "art. 9(2)(h)")).complies()
        );
    }

    #[test]
    fn judgement_principles_are_not_checked() {
        for check in [
            PrincipleCheck::Proportionality,
            PrincipleCheck::Accessibility,
            PrincipleCheck::FreedomOfExpression,
            PrincipleCheck::PropertyRights,
            PrincipleCheck::Custom {
                description: "dignity".to_string(),
            },
        ] {
            assert!(matches!(
                assess_principle(&statute(EffectType::Grant), &check),
                PrincipleFinding::NotChecked { .. }
            ));
        }
    }
}
