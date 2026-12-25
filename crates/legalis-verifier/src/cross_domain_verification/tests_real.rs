//! Tests of treaty checks and cross-border analysis against values worked
//! out by hand.

use super::*;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

fn statute(id: &str, jurisdiction: &str, effect: EffectType, what: &str) -> Statute {
    Statute::new(id, id, Effect::new(effect, what)).with_jurisdiction(jurisdiction)
}

fn voting_treaty() -> TreatyInstrument {
    TreatyInstrument::new(
        "VOTE-1",
        vec![
            TreatyRequirement::new(
                "Art. 1",
                "Voting rights are not taken away",
                TreatyScope::EffectDescriptionContains("voting".to_string()),
                TreatyRule::ForbidEffectType(EffectType::Revoke),
            ),
            TreatyRequirement::new(
                "Art. 2",
                "The voting age is at most 21: a statute may not apply below 16",
                TreatyScope::EffectType(EffectType::Grant),
                TreatyRule::RequireApplicabilityEntails(Condition::age(
                    ComparisonOp::GreaterOrEqual,
                    16,
                )),
            ),
            TreatyRequirement::new(
                "Art. 3",
                "Nothing applies to children under 10",
                TreatyScope::AllStatutes,
                TreatyRule::ForbidApplicabilityOverlap(Condition::age(ComparisonOp::LessThan, 10)),
            ),
        ],
    )
}

fn verifier() -> CrossDomainVerifier {
    let mut v = CrossDomainVerifier::new(CrossDomainConfig::default());
    v.register_treaty(voting_treaty());
    v
}

/// 0.1.6 had a built-in GDPR: any keyword of "Data Protection", "Privacy
/// Rights" or "Consent Management" in the title made a statute compliant.
#[test]
fn no_treaty_is_built_in() {
    let v = CrossDomainVerifier::new(CrossDomainConfig::default());
    assert!(v.treaty_ids().is_empty());
    let statute = Statute::new(
        "DATA-2026",
        "Data Protection Act",
        Effect::new(
            EffectType::Obligation,
            "Protect personal data and privacy rights",
        ),
    );
    for id in ["GDPR", "TRIPS", "Vienna Convention"] {
        let result = v.verify_treaty_compliance(&statute, id);
        assert!(!result.is_compliant, "{id}");
        assert!(result.violations[0].contains("Unknown treaty"));
        assert!(result.relevant_articles.is_empty());
        assert!(v.try_verify_treaty_compliance(&statute, id).is_err());
    }
}

#[test]
fn a_compliant_statute_satisfies_every_requirement_in_scope() {
    let compliant = statute("ok", "US", EffectType::Grant, "Voting")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let assessment = verifier()
        .try_verify_treaty_compliance(&compliant, "VOTE-1")
        .expect("registered");
    assert_eq!(assessment.outcomes.len(), 3);
    assert_eq!(assessment.outcomes[0].status, RequirementStatus::Satisfied);
    assert_eq!(assessment.outcomes[1].status, RequirementStatus::Satisfied);
    assert_eq!(assessment.outcomes[2].status, RequirementStatus::Satisfied);
    assert!(assessment.is_compliant());
    let old_shape = verifier().verify_treaty_compliance(&compliant, "VOTE-1");
    assert!(old_shape.is_compliant);
    assert_eq!(old_shape.compliance_score, 100);
    assert_eq!(old_shape.relevant_articles, ["Art. 1", "Art. 2", "Art. 3"]);
}

#[test]
fn violations_are_found_by_effect_entailment_and_overlap() {
    let v = verifier();
    // Art. 1: a revocation of voting rights.
    let revoke = statute("r", "US", EffectType::Revoke, "Voting rights");
    let a = v
        .try_verify_treaty_compliance(&revoke, "VOTE-1")
        .expect("registered");
    assert!(matches!(
        a.outcomes[0].status,
        RequirementStatus::Violated { .. }
    ));
    assert_eq!(a.outcomes[1].status, RequirementStatus::NotApplicable);
    assert!(!a.is_compliant());
    // Art. 2: a grant that applies from age 12 is below the standard.
    let young = statute("y", "US", EffectType::Grant, "Voting")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 12));
    let a = v
        .try_verify_treaty_compliance(&young, "VOTE-1")
        .expect("registered");
    assert_eq!(a.outcomes[0].status, RequirementStatus::Satisfied);
    assert!(
        matches!(&a.outcomes[1].status, RequirementStatus::Violated { reason } if reason.contains("age"))
    );
    // Art. 3: a statute that applies from age 5 reaches children under 10.
    let female = statute("f", "US", EffectType::Obligation, "Schooling")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 5));
    let a = v
        .try_verify_treaty_compliance(&female, "VOTE-1")
        .expect("registered");
    assert!(
        matches!(&a.outcomes[2].status, RequirementStatus::Violated { reason } if reason.contains("age"))
    );
    // The 0.1.6 shape lists them.
    let r = v.verify_treaty_compliance(&female, "VOTE-1");
    assert!(!r.is_compliant);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.compliance_score, 80);
}

#[test]
fn an_undecided_requirement_is_not_compliance() {
    let v = verifier();
    let opaque =
        statute("p", "US", EffectType::Grant, "Voting").with_precondition(Condition::Pattern {
            attribute: "name".to_string(),
            pattern: "^a".to_string(),
            negated: false,
        });
    let a = v
        .try_verify_treaty_compliance(&opaque, "VOTE-1")
        .expect("registered");
    assert!(!a.is_compliant());
    assert!(!a.undecided().is_empty());
    assert!(a.violations().is_empty());
    let r = v.verify_treaty_compliance(&opaque, "VOTE-1");
    assert!(!r.is_compliant);
    assert!(r.violations.iter().any(|x| x.contains("not established")));
}

#[test]
fn effect_parameter_and_discretion_rules() {
    let mut v = CrossDomainVerifier::new(CrossDomainConfig::default());
    v.register_treaty(TreatyInstrument::new(
        "PROC",
        vec![
            TreatyRequirement::new(
                "Art. 9",
                "An appeal body is named",
                TreatyScope::Jurisdiction("US".to_string()),
                TreatyRule::RequireEffectParameter {
                    key: "appeal".to_string(),
                    value: Some("tribunal".to_string()),
                },
            ),
            TreatyRequirement::new(
                "Art. 10",
                "No discretion",
                TreatyScope::AppliesTo("Citizen".to_string()),
                TreatyRule::RequireNoDiscretion,
            ),
        ],
    ));
    let mut s = Statute::new(
        "s",
        "s",
        Effect::new(EffectType::Grant, "x").with_parameter("appeal", "court"),
    )
    .with_jurisdiction("US");
    s.applies_to = vec!["citizen".to_string()];
    s.discretion_logic = Some("officer decides".to_string());
    let a = v
        .try_verify_treaty_compliance(&s, "PROC")
        .expect("registered");
    assert_eq!(a.violations().len(), 2);
    s.effect = Effect::new(EffectType::Grant, "x").with_parameter("appeal", "tribunal");
    s.discretion_logic = None;
    assert!(
        v.try_verify_treaty_compliance(&s, "PROC")
            .expect("registered")
            .is_compliant()
    );
    // Out of scope: another jurisdiction and another entity type.
    let other = Statute::new("o", "o", Effect::new(EffectType::Grant, "x")).with_jurisdiction("JP");
    let a = v
        .try_verify_treaty_compliance(&other, "PROC")
        .expect("registered");
    assert!(
        a.outcomes
            .iter()
            .all(|o| o.status == RequirementStatus::NotApplicable)
    );
}

/// `100 - violations * 20` overflowed `u8` from 13 violations and
/// underflowed from 6.
#[test]
fn many_violations_do_not_overflow_the_score() {
    let mut r = TreatyComplianceResult::new("T".to_string(), "S".to_string(), true);
    let mut expected = 100u32;
    for i in 1..=300 {
        r.add_violation(format!("v{i}"));
        expected = 100u32.saturating_sub(20 * i);
        assert_eq!(u32::from(r.compliance_score), expected, "{i} violations");
    }
    assert_eq!(expected, 0);
}

// ----------------------------------------------------------- cross-border

#[test]
fn identical_counterparts_are_fully_compatible() {
    let statutes = vec![
        statute("us", "US", EffectType::Grant, "Voting")
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        statute("jp", "JP", EffectType::Grant, "voting")
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
    ];
    let a = verifier().analyze_cross_border("US", "JP", &statutes);
    assert_eq!(a.compatibility_score, 100);
    assert!(a.differences.is_empty());
    assert!(a.harmonization_opportunities.is_empty());
}

#[test]
fn an_unmatched_statute_lowers_the_score_by_the_mean() {
    let vote = |id, j| {
        statute(id, j, EffectType::Grant, "Voting")
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
    };
    let statutes = vec![
        vote("us-vote", "US"),
        statute("us-tax", "US", EffectType::Obligation, "Pay tax"),
        vote("jp-vote", "JP"),
    ];
    let a = verifier().analyze_cross_border("US", "JP", &statutes);
    // Scores 1, 0, 1 over three statutes: 66.67 %.
    assert_eq!(a.compatibility_score, 67);
    assert_eq!(a.differences.len(), 1);
    assert!(a.differences[0].contains("us-tax"));
    assert!(a.harmonization_opportunities[0].contains("Pay tax"));
}

#[test]
fn a_conflicting_counterpart_scores_zero() {
    let statutes = vec![
        statute("us", "US", EffectType::Grant, "Voting")
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        statute("jp", "JP", EffectType::Revoke, "Voting")
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21)),
    ];
    let a = verifier().analyze_cross_border("US", "JP", &statutes);
    assert_eq!(a.compatibility_score, 0);
    assert_eq!(a.differences.len(), 2);
    assert!(a.differences[0].contains("conflict"));
}

/// One pair: both statutes score the similarity of the pair, so the mean is
/// the similarity.
#[test]
fn partial_similarity_is_the_mean_of_the_pair_similarity() {
    let us = statute("us", "US", EffectType::Grant, "Voting")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let jp = statute("jp", "JP", EffectType::Grant, "Voting")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
    let sim = legalis_core::similarity::statute_similarity(&us, &jp);
    assert!(sim > 0.0 && sim < 1.0, "{sim}");
    let a = verifier().analyze_cross_border("US", "JP", &[us, jp]);
    assert_eq!(f64::from(a.compatibility_score), (sim * 100.0).round());
    assert_eq!(a.harmonization_opportunities.len(), 2);
}

#[test]
fn no_statutes_is_zero_not_fifty() {
    let a = verifier().analyze_cross_border("US", "JP", &[]);
    assert_eq!(a.compatibility_score, 0);
    assert_eq!(a.differences.len(), 1);
}
