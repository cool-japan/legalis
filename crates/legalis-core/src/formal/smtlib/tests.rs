//! Tests of the flat encoding and its SMT-LIB text. The scripts are run
//! with OxiZ's script interface (`oxiz_solver::Context`); an `unknown` or
//! an error from the solver fails a test that expects an answer.

use std::collections::HashMap;

use oxiz_solver::Context;
use proptest::prelude::*;

use super::*;
use crate::formal::{Assignment, FormalSpec, Lowered, Truth, eval, from_context, lower};
use crate::{
    AttributeBasedContext, ComparisonOp, Condition, DurationUnit, Effect, EffectType, Statute,
};

fn statute(id: &str, preconditions: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, Effect::new(EffectType::Grant, id));
    for p in preconditions {
        s = s.with_precondition(p);
    }
    s
}

fn lowered(statutes: &[Statute]) -> Lowered {
    lower(statutes).expect("the test statutes lower")
}

/// The first answer of the script, or the error text.
fn run(text: &str) -> String {
    let mut ctx = Context::new();
    match ctx.execute_script(text) {
        Ok(lines) => lines.first().cloned().unwrap_or_default(),
        Err(e) => format!("error: {e}"),
    }
}

/// One member per precondition being true, plus "in force".
fn decomposed(spec: &FormalSpec, index: usize) -> FlatProblem {
    let s = &spec.statutes()[index];
    let mut b = FlatBuilder::new(spec);
    let in_force = spec.pair(s.in_force()).expect("in the spec").holds;
    let node = b.formula(in_force).expect("imports");
    b.member("in force", node).expect("member");
    for (i, p) in s.preconditions().iter().enumerate() {
        let holds = spec.pair(*p).expect("in the spec").holds;
        let node = b.formula(holds).expect("imports");
        b.member(format!("precondition {i}"), node).expect("member");
    }
    b.finish().expect("finishes")
}

#[test]
fn the_acceptance_statute_is_unsat_and_its_core_names_the_first_and_third() {
    let l = lowered(&[statute(
        "s",
        vec![
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
            Condition::income(ComparisonOp::LessThan, 10),
            Condition::age(ComparisonOp::LessThan, 16),
        ],
    )]);
    let problem = decomposed(l.spec(), 0);
    let text = script(
        &problem,
        &ScriptOptions::default().with_get_unsat_core(true),
    );
    let mut ctx = Context::new();
    let lines = ctx.execute_script(&text).expect("the script runs");
    assert_eq!(lines.first().map(String::as_str), Some("unsat"), "{text}");
    // m0 is "in force", m1..m3 the preconditions.
    let core = lines.get(1).cloned().unwrap_or_default();
    assert!(
        core.contains("m1") && core.contains("m3") && !core.contains("m2"),
        "{core}"
    );
}

#[test]
fn the_decomposition_is_the_applicability_formula() {
    let l = lowered(&[statute(
        "s",
        vec![
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
            Condition::income(ComparisonOp::LessThan, 10),
        ],
    )
    .with_exception(crate::StatuteException::new(
        "e",
        "e",
        Condition::has_attribute("veteran"),
    ))]);
    let spec = l.spec();
    let s = &spec.statutes()[0];
    let mut b = FlatBuilder::new(spec);
    let whole = b.formula(s.applies()).expect("imports");
    let mut parts = vec![
        b.formula(spec.pair(s.in_force()).expect("in").holds)
            .expect("imports"),
    ];
    for p in s.preconditions() {
        parts.push(
            b.formula(spec.pair(*p).expect("in").holds)
                .expect("imports"),
        );
    }
    for e in s.exceptions() {
        parts.push(
            b.formula(spec.pair(e.reading()).expect("in").fails)
                .expect("imports"),
        );
    }
    assert_eq!(b.and(&parts).expect("combines"), whole);
}

#[test]
fn a_question_declares_only_the_facts_it_needs_and_splits_by_shared_facts() {
    let l = lowered(&[
        statute("a", vec![Condition::age(ComparisonOp::GreaterOrEqual, 18)]),
        statute("b", vec![Condition::attribute_equals("status", "member")]),
    ]);
    let spec = l.spec();
    let mut b = FlatBuilder::new(spec);
    let a = b.formula(spec.statutes()[0].applies()).expect("imports");
    b.member("a", a).expect("member");
    let only_a = b.clone().finish().expect("finishes");
    assert!(
        only_a
            .declarations()
            .iter()
            .all(|d| d.name().starts_with("age"))
    );
    assert!(only_a.slice().facts_kept() < only_a.slice().facts_total());
    let bb = b.formula(spec.statutes()[1].applies()).expect("imports");
    b.member("b", bb).expect("member");
    let both = b.finish().expect("finishes");
    let parts = both.split().expect("splits");
    assert_eq!(parts.len(), 2);
    let origins: Vec<usize> = parts
        .iter()
        .flat_map(|p| p.members().iter().map(|m| m.origin()))
        .collect();
    assert_eq!(origins, vec![0, 1]);
    for p in &parts {
        assert_eq!(run(&script(p, &ScriptOptions::default())), "sat");
    }
}

#[test]
fn integers_beyond_i64_never_give_a_wrong_answer() {
    // OxiZ 0.3.4 answers `unknown` to any integer of magnitude 2^63 or
    // more; the bound u64::MAX of income is therefore left out. Questions
    // about ordinary incomes are decided, questions that name such a
    // constant are at worst unknown, never wrong.
    let ask = |c: Condition| {
        let l = lowered(&[statute("s", vec![c])]);
        let spec = l.spec();
        let mut b = FlatBuilder::new(spec);
        let n = b.formula(spec.statutes()[0].applies()).expect("imports");
        b.member("applies", n).expect("member");
        run(&script(
            &b.finish().expect("finishes"),
            &ScriptOptions::default(),
        ))
    };
    assert_eq!(ask(Condition::income(ComparisonOp::LessThan, 10)), "sat");
    assert_eq!(
        ask(Condition::income(ComparisonOp::LessThan, 0)),
        "unsat",
        "the lower bound 0 is asserted"
    );
    let at_max = ask(Condition::income(ComparisonOp::GreaterOrEqual, u64::MAX));
    assert!(at_max == "sat" || at_max == "unknown", "{at_max}");
    let above = ask(Condition::income(ComparisonOp::GreaterThan, u64::MAX));
    assert!(above == "unsat" || above == "unknown", "{above}");
}

#[test]
fn awkward_names_cannot_break_the_script() {
    let key = "a|b\n(assert false)\u{2028}; |";
    let l = lowered(&[statute(
        "s\n(assert false)",
        vec![Condition::attribute_equals(key, "v\n(check-sat)")],
    )]);
    let spec = l.spec();
    let mut b = FlatBuilder::new(spec);
    let n = b.formula(spec.statutes()[0].applies()).expect("imports");
    b.member("x\n(assert false)", n).expect("member");
    let text = script(&b.finish().expect("finishes"), &ScriptOptions::default());
    assert!(!text.lines().any(|l| l.trim_start() == "(assert false)"));
    assert_eq!(run(&text), "sat", "{text}");
}

#[test]
fn tall_problems_stay_inside_the_reader_budget() {
    let l = lowered(&[statute(
        "s",
        vec![Condition::has_attribute("a"), Condition::has_attribute("b")],
    )]);
    let spec = l.spec();
    let s = &spec.statutes()[0];
    let mut b = FlatBuilder::new(spec);
    let a = b
        .formula(spec.pair(s.preconditions()[0]).expect("in").holds)
        .expect("imports");
    let c = b
        .formula(spec.pair(s.preconditions()[1]).expect("in").holds)
        .expect("imports");
    let mut top = a;
    for _ in 0..800 {
        let step = b.and(&[top, c]).expect("combines");
        top = b.or(&[step, a]).expect("combines");
        let na = b.not(a).expect("combines");
        top = b.and(&[top, na]).expect("combines");
        top = b.or(&[top, c]).expect("combines");
    }
    b.member("tall", top).expect("member");
    let problem = b.finish().expect("finishes");
    assert!(problem.slice().height() > 2 * SCRIPT_DEFINITION_HEIGHT);
    let text = script(&problem, &ScriptOptions::default());
    assert_eq!(run(&text), "sat");
}

/// The statutes of the property tests: every leaf kind the flat encoding
/// meets, over a handful of attributes.
fn statutes() -> Vec<Statute> {
    vec![
        statute(
            "age-income",
            vec![
                Condition::age(ComparisonOp::GreaterOrEqual, 18),
                Condition::income(ComparisonOp::LessThan, 10),
            ],
        ),
        statute(
            "status",
            vec![
                Condition::attribute_equals("status", "a"),
                Condition::Not(Box::new(Condition::has_attribute("banned"))),
            ],
        ),
        statute(
            "set",
            vec![Condition::SetMembership {
                attribute: "status".to_string(),
                values: vec!["a".to_string(), "b".to_string()],
                negated: true,
            }],
        ),
        statute(
            "hours",
            vec![
                Condition::calculation("hours", ComparisonOp::GreaterOrEqual, 10.5),
                Condition::calculation("hours", ComparisonOp::LessThan, 10.9),
            ],
        ),
        statute(
            "threshold",
            vec![Condition::threshold(
                vec![("points".to_string(), 2.0), ("bonus".to_string(), 0.5)],
                ComparisonOp::GreaterThan,
                21.0,
            )],
        ),
        statute(
            "units",
            vec![
                Condition::duration(ComparisonOp::GreaterOrEqual, 13, DurationUnit::Months),
                Condition::duration(ComparisonOp::LessThan, 1, DurationUnit::Years),
            ],
        ),
        statute(
            "judgment",
            vec![
                Condition::custom("is of good character"),
                Condition::age(ComparisonOp::GreaterOrEqual, 18),
            ],
        ),
        statute(
            "either",
            vec![
                Condition::age(ComparisonOp::LessThan, 30)
                    .or(Condition::attribute_equals("status", "b"))
                    .and(Condition::has_attribute("hours")),
            ],
        ),
    ]
}

/// Values of an attribute that takes part in a sum: integers (the
/// assumption of the exact sum), absent, or no number at all.
fn integer() -> impl Strategy<Value = Option<String>> {
    prop_oneof![
        Just(None),
        Just(Some("x".to_string())),
        (-12i32..12).prop_map(|n| Some(n.to_string())),
    ]
}

fn value() -> impl Strategy<Value = Option<String>> {
    prop_oneof![
        Just(None),
        Just(Some("a".to_string())),
        Just(Some("b".to_string())),
        Just(Some("x".to_string())),
        Just(Some("10.5".to_string())),
        Just(Some("10.9".to_string())),
        Just(Some("-3".to_string())),
        (0u32..40).prop_map(|n| Some(n.to_string())),
    ]
}

fn context() -> impl Strategy<Value = AttributeBasedContext> {
    let keys = [
        "age",
        "income",
        "status",
        "banned",
        "hours",
        "duration_months",
        "duration_years",
    ];
    (
        proptest::collection::vec(value(), keys.len()),
        integer(),
        integer(),
    )
        .prop_map(move |(values, points, bonus)| {
            let attributes: HashMap<String, String> = keys
                .iter()
                .map(|k| k.to_string())
                .zip(values)
                .chain([("points".to_string(), points), ("bonus".to_string(), bonus)])
                .filter_map(|(k, v)| v.map(|v| (k, v)))
                .collect();
            AttributeBasedContext::new(attributes)
        })
}

/// The problem "statute `index` applies", with every declared fact pinned
/// to its value in `assignment`.
fn pinned(spec: &FormalSpec, index: usize, assignment: &Assignment) -> FlatProblem {
    let mut b = FlatBuilder::new(spec);
    let n = b
        .formula(spec.statutes()[index].applies())
        .expect("imports");
    b.member("applies", n).expect("member");
    let facts: Vec<_> = b
        .clone()
        .finish()
        .expect("finishes")
        .declarations()
        .iter()
        .map(|d| d.fact())
        .collect();
    for f in facts {
        let pin = b
            .equals(f, assignment.get(f).expect("a value for every fact"))
            .expect("pins");
        b.member("pin", pin).expect("member");
    }
    b.finish().expect("finishes")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Every axiom of every question holds in every real case: what makes
    /// an unsat answer sound, modulo lowering.
    #[test]
    fn axioms_hold_in_every_real_case(ctx in context()) {
        let l = lowered(&statutes());
        let spec = l.spec();
        let assignment = from_context(spec, &ctx).expect("inside the domain");
        for index in 0..spec.statutes().len() {
            let problem = decomposed(spec, index);
            let values = problem.values_of(&assignment).expect("projects");
            prop_assert!(problem.admits(&values).expect("evaluates"));
            // ... and the members say what the evaluator says.
            let nodes = problem.evaluate(&values).expect("evaluates");
            let all = problem.members().iter().all(|m| nodes[m.node().index()]);
            let truth = eval(spec, &assignment).expect("evaluates").statutes()[index];
            prop_assert_eq!(all, truth == Truth::True);
        }
    }

    /// The script of "applies", pinned to a real case, is sat exactly when
    /// the evaluator says the statute applies in that case.
    #[test]
    fn pinned_scripts_agree_with_the_evaluator(ctx in context()) {
        let l = lowered(&statutes());
        let spec = l.spec();
        let assignment = from_context(spec, &ctx).expect("inside the domain");
        let truths = crate::formal::replay(&statutes(), &ctx);
        for (index, truth) in truths.iter().enumerate() {
            let text = script(&pinned(spec, index, &assignment), &ScriptOptions::default());
            let want = if *truth == Truth::True { "sat" } else { "unsat" };
            prop_assert_eq!(run(&text), want, "statute {}", index);
        }
    }
}

#[test]
fn blocking_a_model_asks_for_another_one() {
    let l = lowered(&[statute("s", vec![Condition::has_attribute("a")])]);
    let spec = l.spec();
    let mut b = FlatBuilder::new(spec);
    let n = b.formula(spec.statutes()[0].applies()).expect("imports");
    b.member("applies", n).expect("member");
    let problem = b.finish().expect("finishes");
    assert_eq!(problem.declarations().len(), 1);
    let x = FlatVar::new(0);
    let blocked = problem
        .blocking(&[(x, crate::formal::Value::Bool(true))])
        .expect("blocks");
    assert_eq!(run(&script(&blocked, &ScriptOptions::default())), "unsat");
    assert_eq!(blocked.axioms().len(), problem.axioms().len() + 1);
}

#[test]
fn an_assumption_about_an_attribute_is_kept_with_any_fact_of_it() {
    // The text "10.5" of `a` is excluded by a domain formula about the
    // text alone, because the sum makes `a` an integer attribute: the
    // problem declares no integer fact of `a`, yet depends on the
    // assumption about it.
    let sum = Condition::Threshold {
        attributes: vec![("a".to_string(), 1.0), ("b".to_string(), 1.0)],
        operator: ComparisonOp::GreaterOrEqual,
        value: 0.0,
    };
    let l = lowered(&[
        statute("eq", vec![Condition::attribute_equals("a", "10.5")]),
        statute("sum", vec![sum]),
    ]);
    let spec = l.spec();
    let mut b = FlatBuilder::new(spec);
    let applies = b.formula(spec.statutes()[0].applies()).expect("imports");
    b.member("applies", applies).expect("member");
    let problem = b.finish().expect("finishes");
    assert!(
        problem
            .declarations()
            .iter()
            .all(|d| !d.name().starts_with("attr.integer")),
        "{:?}",
        problem.declarations()
    );
    let assumptions = problem.assumptions();
    assert_eq!(assumptions.len(), 1, "{assumptions:?}");
    assert!(assumptions[0].contains("\"a\""), "{assumptions:?}");
    // Split into components, the one about `a` keeps it.
    let parts = problem.split().expect("splits");
    assert!(
        parts.iter().any(|p| !p.assumptions().is_empty()),
        "{parts:?}"
    );
    // The statutes themselves: the first depends on the assumption about
    // `a`, the second on both.
    assert_eq!(spec.assumptions_of(&[0]).expect("slices").len(), 1);
    assert_eq!(spec.assumptions_of(&[1]).expect("slices").len(), 2);
    assert!(spec.assumptions_of(&[2]).is_err());
}
