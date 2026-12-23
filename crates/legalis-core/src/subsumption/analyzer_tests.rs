//! Tests of [`crate::SubsumptionAnalyzer`].

use crate::{ComparisonOp, Condition, Effect, Statute, SubsumptionAnalyzer};

fn vote(id: &str, conditions: Vec<Condition>) -> Statute {
    conditions
        .into_iter()
        .fold(Statute::new(id, id, Effect::grant("vote")), |s, c| {
            s.with_precondition(c)
        })
}

fn adult() -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, 18)
}

#[test]
fn not_and_or_do_not_imply_their_operands() {
    let general = vote("general", vec![adult()]);
    // 0.1.6 treated an atom under Not or inside Or as implied.
    let negated = vote("negated", vec![Condition::Not(Box::new(adult()))]);
    let either = vote(
        "either",
        vec![adult().or(Condition::has_attribute("citizen"))],
    );
    assert!(!SubsumptionAnalyzer::subsumes(&general, &negated));
    assert!(!SubsumptionAnalyzer::subsumes(&general, &either));
    assert_eq!(
        SubsumptionAnalyzer::try_subsumes(&general, &negated),
        Ok(false)
    );
    // A conjunction does imply its conjuncts.
    let both = vote(
        "both",
        vec![adult().and(Condition::has_attribute("citizen"))],
    );
    assert!(SubsumptionAnalyzer::subsumes(&general, &both));
    assert!(!SubsumptionAnalyzer::subsumes(&both, &general));
}

#[test]
fn numeric_implication_is_decided_exactly() {
    let over_18 = vote("18", vec![adult()]);
    let over_21 = vote("21", vec![Condition::age(ComparisonOp::GreaterThan, 20)]);
    // age > 20 implies age >= 18 (0.1.6 compared only equal operators).
    assert!(SubsumptionAnalyzer::subsumes(&over_18, &over_21));
    assert!(!SubsumptionAnalyzer::subsumes(&over_21, &over_18));
    // Two conditions on one statute against a single stricter one.
    let range = vote(
        "range",
        vec![adult(), Condition::age(ComparisonOp::LessThan, 65)],
    );
    let narrow = vote(
        "narrow",
        vec![
            Condition::AttributeEquals {
                key: "x".into(),
                value: "y".into(),
            }
            .and(Condition::age(ComparisonOp::Equal, 30)),
        ],
    );
    assert!(SubsumptionAnalyzer::subsumes(&range, &narrow));
}

#[test]
fn undecidable_atoms_fall_back_to_the_sound_syntactic_test() {
    let pattern = Condition::matches_pattern("code", "^A");
    let general = vote("g", vec![pattern.clone()]);
    let same = vote("s", vec![pattern.clone().and(adult())]);
    // Equal atoms under a conjunction: established syntactically.
    assert_eq!(SubsumptionAnalyzer::try_subsumes(&general, &same), Ok(true));
    // Not established either way: an error, and `subsumes` says false.
    let other = vote("o", vec![Condition::matches_pattern("code", "^AB")]);
    assert!(SubsumptionAnalyzer::try_subsumes(&general, &other).is_err());
    assert!(!SubsumptionAnalyzer::subsumes(&general, &other));
    let negated = vote("n", vec![Condition::Not(Box::new(pattern))]);
    assert!(SubsumptionAnalyzer::try_subsumes(&general, &negated).is_err());
}
