use super::*;
use crate::{StatuteException, TemporalValidity};
use chrono::{NaiveDate, TimeZone, Utc};

fn sample() -> Statute {
    Statute::new(
        "JP-PENSION-1",
        "Old-age pension",
        Effect::grant("pension")
            .with_parameter("amount", "65000")
            .with_parameter("currency", "JPY"),
    )
    .with_precondition(
        Condition::age(ComparisonOp::GreaterOrEqual, 65)
            .and(Condition::income(ComparisonOp::LessThan, u64::MAX).not()),
    )
    .with_precondition(Condition::calculation(
        "income * 0.2",
        ComparisonOp::GreaterThan,
        0.1,
    ))
    .with_jurisdiction("JP")
    .with_version(3)
    .with_temporal_validity(
        TemporalValidity::new()
            .with_effective_date(NaiveDate::from_ymd_opt(2026, 4, 1).unwrap())
            .with_enacted_at(Utc.with_ymd_and_hms(2025, 12, 1, 0, 0, 0).unwrap()),
    )
    .with_exception(StatuteException::new(
        "minor",
        "Does not apply to minors",
        Condition::age(ComparisonOp::LessThan, 18),
    ))
}

#[test]
fn golden_vector_is_stable() {
    // Pinned: a change here changes every stored statute digest, which
    // needs a new domain tag (digest model version), not an edit.
    assert_eq!(
        statute_digest(&sample()).unwrap().to_hex(),
        GOLDEN_STATUTE_DIGEST
    );
    assert_eq!(
        condition_digest(&Condition::age(ComparisonOp::GreaterOrEqual, 18))
            .unwrap()
            .to_hex(),
        GOLDEN_CONDITION_DIGEST
    );
}

// The hashing step was recomputed independently (Python json with sorted
// keys and hashlib over the same transcript framing as the condition
// vector below) from this statute's digest model.
const GOLDEN_STATUTE_DIGEST: &str =
    "b6306cd40460e8d8086e1663f315cdb68f3aab8cc78e145636476344fd632feb";
// Recomputed independently (Python hashlib) from the documented
// construction: SHA-256(F("legalis-crypto/transcript/v1") || F(domain) ||
// F("jcs") || F(b'[{"operator":"GreaterOrEqual","type":"Age","value":18}]')).
const GOLDEN_CONDITION_DIGEST: &str =
    "ce6ede704c928b74ed55f03ede86d4c854422a6064ab0d408072c67a06aa8c86";

#[test]
fn legacy_0_1_6_hash_still_verifies() {
    // sha256(b"testTest StatuteGrantGrant1"), what 0.1.6 StatuteHasher::hash
    // returned for this statute (recomputed with Python hashlib).
    let s = Statute::new(
        "test",
        "Test Statute",
        Effect::new(EffectType::Grant, "Grant"),
    );
    let old = "484c98ed83500a2fc90ed081c6d9d498d2b0f77b051c3b6165b9dd4fb4d98623";
    assert!(crate::formats::StatuteHasher::verify_legacy_v016(&s, old));
    assert!(!crate::formats::StatuteHasher::try_verify(&s, old).unwrap());
    assert!(!crate::formats::StatuteHasher::verify_legacy_v016(
        &s.clone().with_version(2),
        old
    ));
}

#[test]
fn parameter_insertion_order_does_not_matter() {
    let mut a = Effect::grant("x");
    let mut b = Effect::grant("x");
    let keys: Vec<String> = (0..40).map(|i| format!("k{i}")).collect();
    for k in &keys {
        a.parameters.insert(k.clone(), format!("v{k}"));
    }
    for k in keys.iter().rev() {
        b.parameters.insert(k.clone(), format!("v{k}"));
    }
    assert_eq!(effect_digest(&a).unwrap(), effect_digest(&b).unwrap());
}

#[test]
fn every_statute_field_is_covered() {
    let base = sample();
    let d0 = statute_digest(&base).unwrap();
    let variants: Vec<Statute> = vec![
        {
            let mut s = base.clone();
            s.id.push('x');
            s
        },
        {
            let mut s = base.clone();
            s.title.push('x');
            s
        },
        {
            let mut s = base.clone();
            s.preconditions.pop();
            s
        },
        {
            let mut s = base.clone();
            s.effect.parameters.insert("amount".into(), "65001".into());
            s
        },
        base.clone().with_discretion("judge decides"),
        {
            let mut s = base.clone();
            s.temporal_validity.expiry_date = NaiveDate::from_ymd_opt(2030, 1, 1);
            s
        },
        {
            let mut s = base.clone();
            s.temporal_validity.enacted_at = Some(
                Utc.with_ymd_and_hms(2025, 12, 1, 0, 0, 0).unwrap()
                    + chrono::Duration::nanoseconds(1),
            );
            s
        },
        base.clone().with_version(4),
        base.clone().with_jurisdiction("JP-13"),
        {
            let mut s = base.clone();
            s.derives_from.push("JP-PENSION-0".into());
            s
        },
        {
            let mut s = base.clone();
            s.applies_to.push("person".into());
            s
        },
        {
            let mut s = base.clone();
            s.exceptions[0].condition = Condition::age(ComparisonOp::LessThan, 19);
            s
        },
    ];
    let mut seen = std::collections::HashSet::new();
    seen.insert(d0.to_hex());
    for v in &variants {
        assert!(seen.insert(statute_digest(v).unwrap().to_hex()), "{v:?}");
    }
}

#[test]
fn tree_shape_is_part_of_the_digest() {
    let a = Condition::has_attribute("a");
    let b = Condition::has_attribute("b");
    let c = Condition::has_attribute("c");
    let left = a.clone().and(b.clone()).or(c.clone());
    let right = a.and(b.or(c));
    assert_ne!(
        condition_digest(&left).unwrap(),
        condition_digest(&right).unwrap()
    );
}

#[test]
fn domains_separate_kinds() {
    let c = Condition::custom("x");
    let e = Effect::new(EffectType::Custom, "x");
    assert_ne!(
        condition_digest(&c).unwrap().as_bytes(),
        effect_digest(&e).unwrap().as_bytes()
    );
}

#[test]
fn numbers_beyond_json_range_and_non_finite_values_are_total() {
    let big = Condition::income(ComparisonOp::Equal, u64::MAX);
    let big2 = Condition::income(ComparisonOp::Equal, u64::MAX - 1);
    assert_ne!(
        condition_digest(&big).unwrap(),
        condition_digest(&big2).unwrap()
    );
    let nan = Condition::calculation("x", ComparisonOp::Equal, f64::NAN);
    let inf = Condition::calculation("x", ComparisonOp::Equal, f64::INFINITY);
    let ninf = Condition::calculation("x", ComparisonOp::Equal, f64::NEG_INFINITY);
    let d: std::collections::HashSet<String> = [nan, inf, ninf]
        .iter()
        .map(|c| condition_digest(c).unwrap().to_hex())
        .collect();
    assert_eq!(d.len(), 3);
    let pz = Condition::calculation("x", ComparisonOp::Equal, 0.0);
    let nz = Condition::calculation("x", ComparisonOp::Equal, -0.0);
    assert_eq!(pz, nz);
    assert_eq!(
        condition_digest(&pz).unwrap(),
        condition_digest(&nz).unwrap()
    );
}

#[test]
fn deep_conditions_have_digests() {
    let mut c = Condition::has_attribute("x");
    for _ in 0..5_000 {
        c = Condition::Not(Box::new(c));
    }
    assert!(condition_digest(&c).is_ok());
    // Dismantle iteratively so the test does not depend on drop depth.
    let mut cur = c;
    while let Condition::Not(inner) = cur {
        cur = *inner;
    }
}

#[test]
fn prefixed_form_matches() {
    let s = sample();
    let p = statute_digest_prefixed(&s).unwrap();
    assert_eq!(p.as_bytes(), statute_digest(&s).unwrap().as_bytes());
    assert!(verify_statute_digest(&s, &statute_digest(&s).unwrap()).unwrap());
}
