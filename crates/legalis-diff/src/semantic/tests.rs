use super::*;
use crate::diff;
use chrono::NaiveDate;
use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, EvaluationContext,
};
use proptest::prelude::*;

fn test_statute() -> Statute {
    Statute::new(
        "test-statute",
        "Test Statute",
        Effect::new(EffectType::Grant, "Test benefit"),
    )
    .with_precondition(Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    })
}

#[test]
fn test_title_change_semantic() {
    let old = test_statute();
    let mut new = old.clone();
    new.title = "Updated Test Statute".to_string();

    let structural_diff = diff(&old, &new).unwrap();
    let semantic_diff = analyze_semantic_diff(&structural_diff);

    assert_eq!(semantic_diff.semantic_changes.len(), 1);
    assert!(matches!(
        semantic_diff.semantic_changes[0].semantic_type,
        SemanticChangeType::Clarification | SemanticChangeType::TechnicalCorrection
    ));
}

#[test]
fn test_scope_expansion() {
    let old = test_statute();
    let mut new = old.clone();
    // Remove the precondition means scope expansion
    new.preconditions.clear();

    let structural_diff = diff(&old, &new).unwrap();
    let semantic_diff = analyze_semantic_diff(&structural_diff);

    assert!(semantic_diff.semantic_impact.eligibility_broadened);
}

#[test]
fn test_scope_reduction() {
    let old = test_statute();
    let new = old.clone().with_precondition(Condition::Income {
        operator: ComparisonOp::LessOrEqual,
        value: 5000000,
    });

    let structural_diff = diff(&old, &new).unwrap();
    let semantic_diff = analyze_semantic_diff(&structural_diff);

    assert!(semantic_diff.semantic_impact.eligibility_narrowed);
}

#[test]
fn test_intent_change() {
    let old = test_statute();
    let mut new = old.clone();
    new.effect = Effect::new(EffectType::Revoke, "Revoke benefit");

    let structural_diff = diff(&old, &new).unwrap();
    let semantic_diff = analyze_semantic_diff(&structural_diff);

    assert!(semantic_diff.semantic_impact.intent_changed);
}

#[test]
fn test_semantically_equivalent() {
    let statute1 = test_statute();
    let mut statute2 = statute1.clone();
    statute2.title = "Different Title".to_string();

    // Different titles but same legal logic ARE semantically equivalent
    // (titles are just labels, not legal substance)
    assert!(are_semantically_equivalent(&statute1, &statute2));

    // But different preconditions are NOT equivalent
    let mut statute3 = statute1.clone();
    statute3.preconditions.clear();
    assert!(!are_semantically_equivalent(&statute1, &statute3));
}

#[test]
fn test_pattern_detection() {
    let old = test_statute();
    let mut new = old.clone();
    new.preconditions.clear(); // Remove all preconditions = scope expansion
    new.title = "New Title".to_string();

    let structural_diff = diff(&old, &new).unwrap();
    let semantic_diff = analyze_semantic_diff(&structural_diff);

    // Should detect some patterns
    assert!(!semantic_diff.patterns.is_empty() || !semantic_diff.semantic_changes.is_empty());
}

#[test]
fn test_confidence_scores() {
    let old = test_statute();
    let mut new = old.clone();
    new.title = "New Title".to_string();

    let structural_diff = diff(&old, &new).unwrap();
    let semantic_diff = analyze_semantic_diff(&structural_diff);

    // All semantic changes should have confidence scores
    for change in &semantic_diff.semantic_changes {
        assert!(change.confidence > 0.0 && change.confidence <= 1.0);
    }

    assert!(semantic_diff.semantic_impact.overall_confidence > 0.0);
    assert!(semantic_diff.semantic_impact.overall_confidence <= 1.0);
}

fn law(preconditions: Vec<Condition>, exceptions: Vec<Condition>) -> Statute {
    let mut statute = Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit"));
    statute.preconditions = preconditions;
    statute.exceptions = exceptions
        .into_iter()
        .enumerate()
        .map(|(i, condition)| StatuteException::new(format!("e{i}"), "Exception", condition))
        .collect();
    statute
}

fn age(operator: ComparisonOp, value: u32) -> Condition {
    Condition::age(operator, value)
}

fn income(operator: ComparisonOp, value: u64) -> Condition {
    Condition::income(operator, value)
}

fn pattern(text: &str) -> Condition {
    Condition::matches_pattern("status", text)
}

fn same(old: &Statute, new: &Statute) -> bool {
    let forth = are_semantically_equivalent(old, new);
    assert_eq!(forth, are_semantically_equivalent(new, old));
    forth
}

use ComparisonOp::{Equal, GreaterOrEqual, GreaterThan, LessOrEqual, LessThan, NotEqual};

#[test]
fn the_same_requirement_in_other_forms() {
    let base = law(
        vec![age(GreaterOrEqual, 18), income(LessOrEqual, 50_000)],
        Vec::new(),
    );
    let and = |a, b| Condition::And(Box::new(a), Box::new(b));
    let or = |a, b| Condition::Or(Box::new(a), Box::new(b));
    let not = |a| Condition::Not(Box::new(a));
    for other in [
        // another order, one condition for two, a redundant one more
        law(
            vec![income(LessThan, 50_001), age(GreaterThan, 17)],
            Vec::new(),
        ),
        law(
            vec![and(age(GreaterOrEqual, 18), income(LessOrEqual, 50_000))],
            Vec::new(),
        ),
        law(
            vec![
                age(GreaterOrEqual, 18),
                age(GreaterOrEqual, 16),
                income(LessOrEqual, 50_000),
            ],
            Vec::new(),
        ),
        // the limits as exceptions
        law(
            Vec::new(),
            vec![age(LessThan, 18), income(GreaterThan, 50_000)],
        ),
        law(
            vec![not(or(income(GreaterThan, 50_000), age(LessThan, 18)))],
            Vec::new(),
        ),
    ] {
        assert!(same(&base, &other), "{:?}", other.preconditions);
    }
    for other in [
        law(vec![age(GreaterOrEqual, 18)], Vec::new()),
        law(
            vec![or(age(GreaterOrEqual, 18), income(LessOrEqual, 50_000))],
            Vec::new(),
        ),
        law(
            vec![age(GreaterOrEqual, 18), income(LessOrEqual, 50_001)],
            Vec::new(),
        ),
    ] {
        assert!(!same(&base, &other), "{:?}", other.preconditions);
    }
    // The alternatives of a choice have no order, although an unknown age
    // makes the evaluation of only one of them fail.
    let choice = |a: Condition, b: Condition| law(vec![or(a, b)], Vec::new());
    assert!(same(
        &choice(age(GreaterOrEqual, 65), income(LessThan, 100)),
        &choice(income(LessThan, 100), age(GreaterOrEqual, 65)),
    ));
}

#[test]
fn conditions_without_classes_are_never_guessed() {
    let with = |p: &str, limit| law(vec![pattern(p), age(GreaterOrEqual, limit)], Vec::new());
    // Equal ones are equal, whatever they mean.
    assert!(same(&with("^a", 18), &with("^a", 18)));
    let reason = |old: &Statute, new: &Statute| match check_equivalence(old, new) {
        Equivalence::Undecided { reason } => Some(reason),
        _ => None,
    };
    let undecided = reason(&with("^a", 18), &with("^(a)", 18));
    assert!(undecided.is_some_and(|r| r.contains("^(a)") || r.contains("^a")));
    // A change about something else is still decided.
    assert!(matches!(
        compare_eligibility(&with("^a", 18), &with("^a", 21)),
        EligibilityChange::Narrowed { .. }
    ));
    // A formula over the age may already say what the new limit says.
    let formula = |limit| {
        let calculation = Condition::Calculation {
            formula: "age * 2".to_string(),
            operator: GreaterOrEqual,
            value: 42.0,
        };
        law(vec![calculation, age(GreaterOrEqual, limit)], Vec::new())
    };
    assert!(reason(&formula(18), &formula(21)).is_some());
    // Free text may be the same requirement in other words.
    let text = |text: &str| {
        let description = text.to_string();
        law(vec![Condition::Custom { description }], Vec::new())
    };
    assert!(same(&text("resident"), &text("resident")));
    assert!(reason(&text("resident"), &text("lives here")).is_some());
    // A stated condition is not taken for one of the replaced ones.
    let stated = Condition::Custom {
        description: format!("condition: {:?}", pattern("^a")),
    };
    assert!(!same(
        &law(vec![pattern("^a")], Vec::new()),
        &law(vec![stated], Vec::new())
    ));
}

#[test]
fn a_requirement_nobody_can_meet_hides_every_other_change() {
    let nobody = vec![age(LessThan, 18), age(GreaterThan, 65)];
    let with = |limit| {
        let mut all = nobody.clone();
        all.push(income(LessThan, limit));
        law(all, Vec::new())
    };
    assert!(same(&with(100), &with(200)));
    assert!(same(&with(100), &law(nobody, Vec::new())));
}

#[test]
fn many_requirements_are_compared() {
    let attribute = |i: usize, value: &str| Condition::AttributeEquals {
        key: format!("k{i}"),
        value: value.to_string(),
    };
    let all = |last: &str| {
        let mut list: Vec<_> = (0..200).map(|i| attribute(i, "yes")).collect();
        list.push(attribute(200, last));
        law(list, Vec::new())
    };
    let mut turned = all("yes");
    turned.preconditions.reverse();
    assert!(same(&all("yes"), &turned));
    assert!(matches!(
        compare_eligibility(&all("yes"), &all("no")),
        EligibilityChange::Shifted { .. }
    ));
}

#[test]
fn when_where_and_with_what_effect_counts() {
    let base = law(vec![age(GreaterOrEqual, 18)], Vec::new());
    let changed = |change: &dyn Fn(&mut Statute)| {
        let mut statute = base.clone();
        change(&mut statute);
        check_equivalence(&base, &statute)
    };
    assert_eq!(
        changed(&|s| {
            s.title = "Other".into();
            s.version += 1;
            s.effect.description = " BENEFIT ".into();
        }),
        Equivalence::Equivalent
    );
    let day = |d| NaiveDate::from_ymd_opt(2025, 1, d);
    type Edit<'a> = &'a dyn Fn(&mut Statute);
    let different: [Edit<'_>; 7] = [
        &|s| s.id = "other".into(),
        &|s| s.jurisdiction = Some("JP".into()),
        &|s| s.applies_to = vec!["person".into()],
        &|s| s.discretion_logic = Some("fairness".into()),
        &|s| s.effect.effect_type = EffectType::Obligation,
        &|s| {
            s.effect.parameters.insert("amount".into(), "1".into());
        },
        &|s| s.temporal_validity.expiry_date = day(31),
    ];
    for change in different {
        let outcome = changed(change);
        assert!(
            matches!(outcome, Equivalence::Different { .. }),
            "{outcome:?}"
        );
    }
    assert!(matches!(
        changed(&|s| s.effect.description = "Help".into()),
        Equivalence::Undecided { .. }
    ));
}

#[test]
fn a_changed_exception_is_classified_by_what_it_says() {
    let kind = |old: Condition, new: Condition| {
        let diff = diff(&law(vec![], vec![old]), &law(vec![], vec![new])).unwrap();
        assert_eq!(diff.changes[0].change_type, ChangeType::Modified);
        analyze_semantic_diff(&diff).semantic_changes[0]
            .semantic_type
            .clone()
    };
    // Excluding incomes over 80 instead of 90 leaves fewer people.
    assert_eq!(
        kind(income(GreaterThan, 90), income(GreaterThan, 80)),
        SemanticChangeType::ScopeReduction
    );
    assert_eq!(
        kind(income(GreaterThan, 90), income(GreaterOrEqual, 91)),
        SemanticChangeType::MeaningPreserving
    );
    assert_eq!(
        kind(pattern("a"), pattern("b")),
        SemanticChangeType::IntentChange
    );
}

#[test]
fn an_unreadable_change_is_not_harmless() {
    let mut diff = diff(
        &law(vec![age(GreaterOrEqual, 18)], vec![]),
        &law(vec![age(GreaterThan, 17)], vec![]),
    )
    .unwrap();
    assert!(is_intent_preserving_refactoring(&diff));
    diff.changes[0].new_value = Some("Age: over 17".to_string());
    let analysis = analyze_semantic_diff(&diff);
    assert_eq!(
        analysis.semantic_changes[0].semantic_type,
        SemanticChangeType::IntentChange
    );
    assert!(!is_intent_preserving_refactoring(&diff));
}

#[test]
fn an_amount_is_not_a_matter_of_wording() {
    let kind = |old: &str, new: &str| {
        let with = |text: &str| Statute::new("law", "Law", Effect::new(EffectType::Grant, text));
        let diff = diff(&with(old), &with(new)).unwrap();
        analyze_semantic_diff(&diff).semantic_changes[0]
            .semantic_type
            .clone()
    };
    assert_eq!(
        kind("Pay 100", "Pay 1000"),
        SemanticChangeType::IntentChange
    );
    for (old, new) in [
        ("Must pay", "Must not pay"),
        ("One hundred euros", "Two hundred euros"),
        ("Pay 100", "Give 100"),
    ] {
        assert_eq!(kind(old, new), SemanticChangeType::IntentChange);
    }
    assert_eq!(
        kind("Must pay", "MUST  pay"),
        SemanticChangeType::MeaningPreserving
    );
    let with = |text: &str| Statute::new("law", "Law", Effect::new(EffectType::Grant, text));
    let refactoring = |old: &str, new: &str| {
        let diff = diff(&with(old), &with(new)).unwrap();
        assert!(
            !analyze_semantic_diff(&diff)
                .semantic_impact
                .primarily_clarifying
        );
        is_intent_preserving_refactoring(&diff)
    };
    assert!(!refactoring("Must pay", "Must not pay"));
    assert!(refactoring("Must pay", "Must  pay"));
}

/// Every kind of condition: the same choice in another order, and a double
/// negation, are never taken for another requirement.
#[test]
fn no_kind_of_condition_seems_to_change_by_its_form() {
    let not = |c: &Condition| Condition::Not(Box::new(c.clone()));
    let or = |a: &Condition, b: &Condition| Condition::Or(Box::new(a.clone()), Box::new(b.clone()));
    let old_age = age(GreaterOrEqual, 65);
    for condition in debug_text::tests::every_kind() {
        for (old, new) in [
            (or(&condition, &old_age), or(&old_age, &condition)),
            (condition.clone(), not(&not(&condition))),
        ] {
            let change = compare_requirement(&old, &new);
            let decided = change == EligibilityChange::Unchanged;
            let opaque = matches!(
                condition,
                Condition::Pattern { .. }
                    | Condition::Calculation { .. }
                    | Condition::Threshold { .. }
                    | Condition::Fuzzy { .. }
                    | Condition::Temporal { .. }
                    | Condition::Custom { .. }
            );
            let open = opaque && matches!(change, EligibilityChange::Undecided { .. });
            assert!(decided || open, "{condition:?}: {change:?}");
        }
    }
}

fn person(facts: &[(&str, u32)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        facts
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
    )
}

#[test]
fn a_population_is_counted() {
    // Ages 0 to 99, and three persons of unknown age.
    let mut population: Vec<_> = (0..100).map(|a| person(&[("age", a)])).collect();
    population.extend((0..3).map(|_| person(&[])));
    let from = |limit| law(vec![age(GreaterOrEqual, limit)], Vec::new());
    let change = measure_population_change(&from(65), &from(60), &population);
    assert_eq!(
        (
            change.population,
            change.undetermined,
            change.gained,
            change.lost
        ),
        (103, 3, 5, 0)
    );
    assert_eq!((change.eligible_before, change.eligible_after), (35, 40));
    // 5 more than 35.
    assert!(
        change
            .percent()
            .is_some_and(|p| (p - 100.0 / 7.0).abs() < 1e-9)
    );
    let back = measure_population_change(&from(60), &from(65), &population);
    assert_eq!(
        (back.gained, back.lost, back.percent()),
        (0, 5, Some(-12.5))
    );
    let none = measure_population_change(&from(100), &from(60), &population);
    assert_eq!((none.eligible_after, none.percent()), (40, None));

    let impact = |old: &Statute, new: &Statute| {
        analyze_semantic_diff_with_population(old, new, &population)
            .unwrap()
            .relaxation_metrics
            .per_condition_impact
            .iter()
            .map(|i| (i.relaxation_score, i.estimated_population_change))
            .collect::<Vec<_>>()
    };
    assert_eq!(impact(&from(60), &from(65)), [(-1.0, -12.5)]);
    // Of the 100 whose age is known, 40 are at least 60.
    assert_eq!(impact(&law(vec![], vec![]), &from(60)), [(-1.0, -60.0)]);
    assert_eq!(impact(&from(80), &law(vec![], vec![])), [(1.0, 400.0)]);
}

#[test]
fn an_analysis_without_a_population_survives_json() {
    let old = law(vec![age(GreaterOrEqual, 18)], Vec::new());
    let analysis = analyze_semantic_diff(&diff(&old, &law(vec![], vec![])).unwrap());
    let text = serde_json::to_string(&analysis).unwrap();
    assert!(text.contains("\"estimated_population_change\":null"));
    let back: SemanticDiff = serde_json::from_str(&text).unwrap();
    let impact = &back.relaxation_metrics.per_condition_impact[0];
    assert!(impact.estimated_population_change.is_nan());
    // As 0.1.6 wrote it.
    let old = text.replace(
        "\"estimated_population_change\":null",
        "\"estimated_population_change\":15.0",
    );
    let back: SemanticDiff = serde_json::from_str(&old).unwrap();
    let impact = &back.relaxation_metrics.per_condition_impact[0];
    assert_eq!(impact.estimated_population_change, 15.0);
}

fn any_condition() -> impl Strategy<Value = Condition> {
    let operator = prop_oneof![
        Just(Equal),
        Just(NotEqual),
        Just(GreaterThan),
        Just(GreaterOrEqual),
        Just(LessThan),
        Just(LessOrEqual)
    ];
    let leaf = (operator, 0u32..5, any::<bool>()).prop_map(|(operator, value, of_age)| {
        if of_age {
            age(operator, value)
        } else {
            income(operator, value.into())
        }
    });
    leaf.prop_recursive(2, 6, 2, |inner| {
        prop_oneof![
            inner.clone().prop_map(|c| Condition::Not(Box::new(c))),
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| Condition::And(Box::new(a), Box::new(b))),
            (inner.clone(), inner).prop_map(|(a, b)| Condition::Or(Box::new(a), Box::new(b))),
        ]
    })
}

fn any_law() -> impl Strategy<Value = Statute> {
    (
        prop::collection::vec(any_condition(), 0..3),
        prop::collection::vec(any_condition(), 0..2),
    )
        .prop_map(|(preconditions, exceptions)| law(preconditions, exceptions))
}

proptest! {
    /// The decision is the one that trying every person gives.
    #[test]
    fn eligibility_is_what_trying_everybody_shows(old in any_law(), new in any_law()) {
        // All limits are below 5, so 0 to 6 are all classes there are.
        let everybody: Vec<_> = (0..7)
            .flat_map(|a| (0..7).map(move |i| person(&[("age", a), ("income", i)])))
            .collect();
        prop_assert_eq!(everybody[48].get_income(), Some(6));
        let counted = measure_population_change(&old, &new, &everybody);
        prop_assert_eq!(counted.undetermined, 0);
        let decided = compare_eligibility(&old, &new);
        let agrees = match decided {
            EligibilityChange::Unchanged => (counted.gained, counted.lost) == (0, 0),
            EligibilityChange::Broadened { .. } => counted.gained > 0 && counted.lost == 0,
            EligibilityChange::Narrowed { .. } => counted.gained == 0 && counted.lost > 0,
            EligibilityChange::Shifted { .. } => counted.gained > 0 && counted.lost > 0,
            EligibilityChange::Undecided { .. } => false,
        };
        prop_assert!(agrees, "{:?} {:?}", decided, counted);
    }
}

#[test]
fn other_criteria_for_discretion_are_not_a_clarification() {
    let with = |text: &str| Statute {
        discretion_logic: Some(text.to_string()),
        ..law(vec![], vec![])
    };
    let kind = |old: &str, new: &str| {
        let diff = diff(&with(old), &with(new)).unwrap();
        analyze_semantic_diff(&diff).semantic_changes[0]
            .semantic_type
            .clone()
    };
    assert_eq!(
        kind("May refuse", "May not refuse"),
        SemanticChangeType::IntentChange
    );
    assert_eq!(
        kind("May refuse", "may  refuse"),
        SemanticChangeType::MeaningPreserving
    );
}
