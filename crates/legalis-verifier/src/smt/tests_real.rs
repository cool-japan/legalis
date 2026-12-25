//! Tests of the string numbering, the unsat core and the encodings that
//! refuse what they cannot translate.

use super::*;
use legalis_core::{ComparisonOp, Condition};

fn age(op: ComparisonOp, v: u32) -> Condition {
    Condition::age(op, v)
}

fn eq(key: &str, value: &str) -> Condition {
    Condition::AttributeEquals {
        key: key.to_string(),
        value: value.to_string(),
    }
}

fn and(a: Condition, b: Condition) -> Condition {
    Condition::And(Box::new(a), Box::new(b))
}

fn prob(inner: Condition, probability: f64, threshold: f64) -> Condition {
    Condition::Probabilistic {
        condition: Box::new(inner),
        probability,
        threshold,
    }
}

// ----------------------------------------------------------- string values

#[test]
fn distinct_strings_are_distinct_values_and_equal_strings_are_equal() {
    let mut v = SmtVerifier::new();
    let values: Vec<String> = (0..60).map(|i| format!("value-{i}")).collect();
    for (i, a) in values.iter().enumerate() {
        // One value excludes every other value of the same attribute.
        let c = and(eq("k", a), eq("k", &values[(i + 1) % values.len()]));
        assert!(!v.is_satisfiable(&c).expect("decided"), "{a}");
        // And a value equals itself.
        assert!(
            v.is_satisfiable(&and(eq("k", a), eq("k", a)))
                .expect("decided")
        );
    }
}

#[test]
fn the_numbering_survives_a_reset_and_serves_set_membership() {
    let mut v = SmtVerifier::new();
    let member = Condition::SetMembership {
        attribute: "colour".to_string(),
        values: vec!["red".to_string(), "green".to_string()],
        negated: false,
    };
    assert!(v.implies(&eq("colour", "red"), &member).expect("decided"));
    v.reset();
    assert!(!v.implies(&eq("colour", "blue"), &member).expect("decided"));
    assert!(v.implies(&eq("colour", "green"), &member).expect("decided"));
    let outside = Condition::SetMembership {
        attribute: "colour".to_string(),
        values: vec!["red".to_string(), "green".to_string()],
        negated: true,
    };
    assert!(!v.is_satisfiable(&and(member, outside)).expect("decided"));
}

#[test]
fn two_patterns_never_share_a_variable() {
    let mut v = SmtVerifier::new();
    let pat = |a: &str, p: &str| Condition::Pattern {
        attribute: a.to_string(),
        pattern: p.to_string(),
        negated: false,
    };
    // Distinct (attribute, pattern) pairs are independent: both can hold or
    // one can fail. The same pair is one atom.
    let not = |c: Condition| Condition::Not(Box::new(c));
    assert!(
        v.is_satisfiable(&and(pat("a", "b:c"), not(pat("a:b", "c"))))
            .expect("decided")
    );
    assert!(
        !v.is_satisfiable(&and(pat("a", "x"), not(pat("a", "x"))))
            .expect("decided")
    );
}

// --------------------------------------------------------------- unsat core

#[test]
fn the_core_leaves_out_what_is_irrelevant() {
    let mut v = SmtVerifier::new();
    let conditions = [
        age(ComparisonOp::GreaterOrEqual, 18),
        Condition::income(ComparisonOp::GreaterOrEqual, 5),
        age(ComparisonOp::LessThan, 18),
        eq("k", "v"),
    ];
    // 0.1.6 returned every index whenever the solver named no core.
    assert_eq!(v.find_unsat_core(&conditions).expect("core"), [0, 2]);
}

#[test]
fn a_core_of_three_cannot_be_shrunk() {
    let mut v = SmtVerifier::new();
    let conditions = [
        age(ComparisonOp::GreaterOrEqual, 1),
        age(ComparisonOp::LessOrEqual, 2),
        and(
            age(ComparisonOp::NotEqual, 1),
            age(ComparisonOp::NotEqual, 2),
        ),
        Condition::income(ComparisonOp::Equal, 3),
    ];
    let core = v.find_unsat_core(&conditions).expect("core");
    assert_eq!(core, [0, 1, 2]);
    // Minimal: every pair of them is satisfiable.
    for skip in &core {
        let rest: Vec<Condition> = core
            .iter()
            .filter(|i| *i != skip)
            .map(|&i| conditions[i].clone())
            .collect();
        let mut all = rest[0].clone();
        for c in &rest[1..] {
            all = and(all, c.clone());
        }
        assert!(v.is_satisfiable(&all).expect("decided"));
    }
}

#[test]
fn a_single_contradictory_condition_is_its_own_core() {
    let mut v = SmtVerifier::new();
    let dead = and(
        age(ComparisonOp::GreaterOrEqual, 30),
        age(ComparisonOp::LessThan, 20),
    );
    let conditions = [age(ComparisonOp::GreaterOrEqual, 1), dead];
    assert_eq!(v.find_unsat_core(&conditions).expect("core"), [1]);
}

#[test]
fn satisfiable_and_empty_sets_have_no_core() {
    let mut v = SmtVerifier::new();
    assert!(v.find_unsat_core(&[]).is_err());
    assert!(
        v.find_unsat_core(&[age(ComparisonOp::GreaterOrEqual, 18)])
            .is_err()
    );
}

#[test]
fn a_core_with_an_untranslatable_condition_is_refused() {
    let mut v = SmtVerifier::new();
    let fuzzy = Condition::Fuzzy {
        attribute: "temperature".to_string(),
        membership_points: vec![(0.0, 0.0), (1.0, 1.0)],
        min_membership: 0.5,
    };
    let conditions = [
        age(ComparisonOp::GreaterOrEqual, 18),
        age(ComparisonOp::LessThan, 18),
        fuzzy,
    ];
    assert!(v.find_unsat_core(&conditions).is_err());
}

// ------------------------------------------------------ what has no encoding

#[test]
fn fuzzy_and_temporal_conditions_are_not_checked() {
    let mut v = SmtVerifier::new();
    let fuzzy = Condition::Fuzzy {
        attribute: "temperature".to_string(),
        membership_points: vec![(0.0, 0.0), (1.0, 1.0)],
        min_membership: 0.5,
    };
    let temporal = Condition::Temporal {
        base_value: 100.0,
        reference_time: 0,
        rate: -0.1,
        operator: ComparisonOp::LessThan,
        target_value: 50.0,
    };
    for c in [&fuzzy, &temporal] {
        // 0.1.6 treated them as a free boolean / integer and so called a
        // fuzzy condition and its negation jointly satisfiable.
        assert!(v.is_satisfiable(c).is_err());
        assert!(v.is_tautology(c).is_err());
        let both = and(c.clone(), Condition::Not(Box::new(c.clone())));
        assert!(v.is_satisfiable(&both).is_err());
    }
}

#[test]
fn probabilistic_conditions_follow_the_evaluators_reading() {
    let mut v = SmtVerifier::new();
    let adult = age(ComparisonOp::GreaterOrEqual, 18);
    let minor = age(ComparisonOp::LessThan, 18);

    // 0.8 >= 0.5: holds exactly when the inner condition holds.
    let likely = prob(adult.clone(), 0.8, 0.5);
    assert!(v.is_satisfiable(&likely).expect("decided"));
    assert!(
        !v.is_satisfiable(&and(likely.clone(), minor.clone()))
            .expect("decided")
    );
    assert!(v.equivalent(&likely, &adult).expect("decided"));

    // 0.8 < 0.9: never holds, however true the inner condition is.
    let unlikely = prob(adult.clone(), 0.8, 0.9);
    assert!(!v.is_satisfiable(&unlikely).expect("decided"));

    // Threshold 0: holds even when the inner condition does not.
    let anything = prob(adult.clone(), 0.2, 0.0);
    assert!(v.is_tautology(&anything).expect("decided"));
    assert!(v.is_satisfiable(&and(anything, minor)).expect("decided"));

    // Tolerance of the evaluator: 0.1 + 0.2 reaches 0.3.
    let tolerant = prob(adult, 0.1 + 0.2, 0.3);
    assert!(v.is_satisfiable(&tolerant).expect("decided"));
}

#[test]
fn probabilistic_parameters_out_of_range_are_refused() {
    let mut v = SmtVerifier::new();
    let adult = age(ComparisonOp::GreaterOrEqual, 18);
    for (p, t) in [
        (1.5, 0.5),
        (0.5, -0.1),
        (f64::NAN, 0.5),
        (0.5, f64::INFINITY),
    ] {
        assert!(
            v.is_satisfiable(&prob(adult.clone(), p, t)).is_err(),
            "{p} {t}"
        );
    }
}

// ----------------------------------------------------- depth and exactness

/// `n` nested negations on a 2 MiB stack.
fn on_a_small_stack(f: fn(&Condition)) {
    let outcome = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let mut c = Condition::HasAttribute {
                key: "k".to_string(),
            };
            for _ in 0..50_000 {
                c = Condition::Not(Box::new(c));
            }
            f(&c);
            c.drop_deep();
        })
        .expect("spawn")
        .join();
    assert!(outcome.is_ok());
}

#[test]
fn deep_conditions_are_refused_and_not_recursed_into() {
    on_a_small_stack(|c| {
        let mut v = SmtVerifier::new();
        let one = std::slice::from_ref(c);
        assert!(v.is_satisfiable(c).is_err());
        assert!(v.is_tautology(c).is_err());
        assert!(v.contradict(c, c).is_err());
        assert!(v.implies(c, c).is_err());
        assert!(v.equivalent(c, c).is_err());
        assert!(v.get_model(c).is_err());
        assert!(v.get_proof(c).is_err());
        assert!(v.assert_condition(c).is_err());
        assert!(v.find_unsat_core(one).is_err());
        assert!(v.explain_unsat(one).is_err());
        assert!(v.simplify(c).is_err());
        assert!(v.check_forall(&[], c).is_err());
        assert!(v.check_exists(&[], c).is_err());
    });
}

#[test]
fn the_complexity_of_a_deep_condition_is_counted() {
    on_a_small_stack(|c| {
        let (score, suggestions) = SmtVerifier::new().analyze_complexity(c);
        assert_eq!(score, 50_001);
        assert!(suggestions.iter().any(|s| s.contains("nested too deeply")));
    });
}

/// `value as i64` turned incomes above `i64::MAX` into negative numbers.
#[test]
fn incomes_above_i64_max_keep_their_value() {
    let mut v = SmtVerifier::new();
    let huge = Condition::income(ComparisonOp::GreaterOrEqual, u64::MAX);
    let small = Condition::income(ComparisonOp::LessThan, 5);
    // Unknown (an error) would be honest; a wrong "satisfiable" is not.
    assert!(!matches!(v.is_satisfiable(&and(huge, small)), Ok(true)));
}

#[test]
fn scaled_abstractions_are_not_checked() {
    let mut v = SmtVerifier::new();
    // 0.0004 and 0 are both 0 after scaling by 1000 and truncating.
    let calculation = Condition::Calculation {
        formula: "x".to_string(),
        operator: ComparisonOp::GreaterThan,
        value: 1000.5,
    };
    let threshold = Condition::Threshold {
        attributes: vec![("x".to_string(), 0.0004)],
        operator: ComparisonOp::GreaterThan,
        value: 0.0,
    };
    let composite = Condition::Composite {
        conditions: vec![(0.0004, Box::new(age(ComparisonOp::GreaterOrEqual, 18)))],
        threshold: 0.0003,
    };
    for c in [calculation, threshold, composite] {
        let e = v.is_satisfiable(&c).expect_err("not checked");
        assert!(e.to_string().contains("not checked"), "{e}");
    }
}
