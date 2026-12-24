//! Statutes shared by the tests of the obligation engine.
//!
//! The three articles of the Civil Code are built here from the patterns
//! of `jurisdictions/jp/src/minpo.rs` (the jurisdiction crate is not a
//! dependency of legalis-formal).

#![allow(dead_code)]

use legalis_core::{
    ComparisonOp, Condition, Effect, EffectType, RelationshipType, Statute, StatuteException,
};
use legalis_formal::engine::{ObligationResult, Report};

fn yes(key: &str) -> Condition {
    Condition::AttributeEquals {
        key: key.to_string(),
        value: "true".to_string(),
    }
}

/// Civil Code article 709 (tort liability).
pub fn article_709() -> Statute {
    Statute::new(
        "minpo-709",
        "民法第709条 不法行為による損害賠償 / Article 709: Tort Liability",
        Effect::new(
            EffectType::Obligation,
            "損害賠償責任 (Liability for Damages)",
        )
        .with_parameter("subject", "加害者 (tortfeasor)")
        .with_parameter("beneficiary", "被害者 (victim)"),
    )
    .with_jurisdiction("JP")
    .with_version(1)
    .with_precondition(Condition::Or(
        Box::new(yes("intent")),
        Box::new(yes("negligence")),
    ))
    .with_precondition(yes("infringement"))
    .with_precondition(yes("causation"))
    .with_precondition(yes("damages_exist"))
}

/// Civil Code article 710 (non-pecuniary damage).
pub fn article_710() -> Statute {
    Statute::new(
        "minpo-710",
        "民法第710条 財産以外の損害の賠償 / Article 710: Non-Pecuniary Damages",
        Effect::new(
            EffectType::Obligation,
            "財産以外の損害の賠償責任 (Liability for non-pecuniary damages)",
        ),
    )
    .with_jurisdiction("JP")
    .with_version(1)
    .with_precondition(yes("article_709_liable"))
    .with_precondition(Condition::Or(
        Box::new(Condition::Or(
            Box::new(yes("bodily_harm")),
            Box::new(yes("liberty_infringement")),
        )),
        Box::new(Condition::Or(
            Box::new(yes("reputation_damage")),
            Box::new(yes("property_rights_violation")),
        )),
    ))
}

/// Civil Code article 715(1) (employer's liability), with the employer's
/// defence of reasonable care written as a negated precondition.
pub fn article_715() -> Statute {
    Statute::new(
        "minpo-715-1",
        "民法第715条第1項 使用者責任 / Article 715(1): Employer's Vicarious Liability",
        Effect::new(
            EffectType::Obligation,
            "使用者の損害賠償責任 (Employer's liability for employee's torts)",
        ),
    )
    .with_jurisdiction("JP")
    .with_version(1)
    .with_precondition(Condition::EntityRelationship {
        relationship_type: RelationshipType::Employment,
        target_entity_id: None,
    })
    .with_precondition(yes("employee_article_709_liable"))
    .with_precondition(yes("during_business_execution"))
    .with_precondition(Condition::Not(Box::new(Condition::And(
        Box::new(yes("reasonable_care_appointment")),
        Box::new(yes("reasonable_care_supervision")),
    ))))
}

/// A numeric statute with an exception.
pub fn benefit() -> Statute {
    Statute::new(
        "benefit",
        "老齢給付 / Old-age benefit",
        Effect::new(EffectType::Grant, "benefit"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65))
    .with_precondition(Condition::has_attribute("resident"))
    .with_exception(StatuteException::new(
        "high-income",
        "所得が5,000,000を超える / income above 5,000,000",
        Condition::income(ComparisonOp::GreaterThan, 5_000_000),
    ))
}

/// A statute no case can satisfy.
pub fn dead() -> Statute {
    Statute::new(
        "dead",
        "Impossible pension",
        Effect::new(EffectType::Grant, "pension"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65))
    .with_precondition(Condition::age(ComparisonOp::LessThan, 18))
}

/// A statute whose second precondition is read as an abstraction: a
/// weighted sum whose multipliers are not multiples of 1/1024.
pub fn weighted() -> Statute {
    Statute::new(
        "weighted",
        "Weighted score",
        Effect::new(EffectType::Grant, "score"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    .with_precondition(Condition::Threshold {
        attributes: vec![("a".to_string(), 0.3), ("b".to_string(), 0.7)],
        operator: ComparisonOp::GreaterOrEqual,
        value: 100.0,
    })
}

/// A statute that takes the benefit away.
pub fn revocation() -> Statute {
    Statute::new(
        "sanction",
        "受給資格の取消し",
        Effect::new(EffectType::Revoke, "benefit"),
    )
    .with_precondition(Condition::has_attribute("sanctioned"))
}

pub fn civil_code() -> Vec<Statute> {
    vec![article_709(), article_710(), article_715()]
}

/// The results about statute `index`.
pub fn of_statute(report: &Report, index: usize) -> Vec<&ObligationResult> {
    report.for_statute(index).collect()
}

/// A statute with a matter of judgment: `Custom` is read as a
/// discretionary abstraction, and the evaluator never decides it.
pub fn discretionary() -> Statute {
    Statute::new(
        "good-cause",
        "Good cause",
        Effect::new(EffectType::Grant, "relief"),
    )
    .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    .with_precondition(Condition::Custom {
        description: "the applicant shows good cause".to_string(),
    })
}
