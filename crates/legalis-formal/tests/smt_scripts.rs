//! The SMT-LIB text of `legalis_core::formal::smtlib` and the direct OxiZ
//! path are the same problem: run the emitted scripts with OxiZ's script
//! interface and compare the verdicts. An `unknown` on either side fails
//! the test.
#![cfg(feature = "smt")]

use legalis_core::formal::smtlib::{FlatBuilder, ScriptOptions, script};
use legalis_core::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, Statute, StatuteException,
};
use legalis_formal::smt::{Finding, ScriptVerdict, SmtChecker, SmtEngine};

fn statute(id: &str, preconditions: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, Effect::new(EffectType::Grant, id));
    for p in preconditions {
        s = s.with_precondition(p);
    }
    s
}

fn statutes() -> Vec<Statute> {
    vec![
        statute(
            "dead",
            vec![
                Condition::age(ComparisonOp::GreaterOrEqual, 18),
                Condition::income(ComparisonOp::LessThan, 10),
                Condition::age(ComparisonOp::LessThan, 16),
            ],
        ),
        statute(
            "hours",
            vec![
                Condition::calculation("hours", ComparisonOp::GreaterOrEqual, 10.5),
                Condition::calculation("hours", ComparisonOp::LessThan, 10.9),
            ],
        ),
        statute(
            "units",
            vec![
                Condition::duration(ComparisonOp::GreaterOrEqual, 13, DurationUnit::Months),
                Condition::duration(ComparisonOp::LessThan, 1, DurationUnit::Years),
            ],
        ),
        statute(
            "text-and-number",
            vec![
                Condition::attribute_equals("x", "5"),
                Condition::threshold(vec![("x".to_string(), 1.0)], ComparisonOp::GreaterThan, 5.0),
            ],
        ),
        statute(
            "sum",
            vec![Condition::threshold(
                vec![("a".to_string(), 2.0), ("b".to_string(), 2.0)],
                ComparisonOp::Equal,
                5.0,
            )],
        ),
        statute(
            "sum-sat",
            vec![Condition::threshold(
                vec![("a".to_string(), 2.0), ("b".to_string(), 0.5)],
                ComparisonOp::Equal,
                5.0,
            )],
        ),
        statute("excepted", vec![Condition::has_attribute("member")]).with_exception(
            StatuteException::new("always", "always", Condition::has_attribute("member")),
        ),
        statute(
            "set",
            vec![
                Condition::SetMembership {
                    attribute: "s".to_string(),
                    values: vec!["a".to_string(), "b".to_string()],
                    negated: false,
                },
                Condition::Not(Box::new(Condition::attribute_equals("s", "a"))),
                Condition::Not(Box::new(Condition::attribute_equals("s", "b"))),
            ],
        ),
        statute(
            "probabilistic",
            vec![Condition::probabilistic(
                Box::new(Condition::has_attribute("p")),
                0.3,
                0.5,
            )],
        ),
    ]
}

#[test]
fn scripts_and_the_direct_path_agree() {
    let statutes = statutes();
    let engine = SmtEngine::default();
    let checker = SmtChecker::new(&statutes, engine.clone()).expect("lowers");
    let spec = checker.spec();
    let mut sat = Vec::new();
    for (i, s) in statutes.iter().enumerate() {
        let mut b = FlatBuilder::new(spec);
        let applies = b.formula(spec.statutes()[i].applies()).expect("imports");
        b.member("applies", applies).expect("member");
        let text = script(&b.finish().expect("finishes"), &ScriptOptions::default());
        let by_script = engine.run_script(&text);
        let direct = checker.can_apply(i).expect("asks");
        match (by_script.verdict(), direct.finding()) {
            (ScriptVerdict::Sat, Finding::Case(_)) => sat.push(s.id.as_str()),
            (ScriptVerdict::Unsat, Finding::NoCase(_)) => {}
            (a, b) => panic!("statute {}: script {a:?}, direct {b:?}\n{text}", s.id),
        }
    }
    assert_eq!(sat, ["hours", "units", "sum-sat"]);
}

#[test]
fn a_script_of_a_core_question_names_the_same_members() {
    let statutes = statutes();
    let engine = SmtEngine::default();
    let checker = SmtChecker::new(&statutes[..1], engine.clone()).expect("lowers");
    let spec = checker.spec();
    let mut b = FlatBuilder::new(spec);
    for (i, p) in spec.statutes()[0].preconditions().iter().enumerate() {
        let n = b
            .formula(spec.pair(*p).expect("in").holds)
            .expect("imports");
        b.member(format!("precondition {i}"), n).expect("member");
    }
    let text = script(
        &b.finish().expect("finishes"),
        &ScriptOptions::default().with_get_unsat_core(true),
    );
    let out = engine.run_script(&text);
    assert_eq!(out.verdict(), &ScriptVerdict::Unsat);
    let core_line = out.lines().get(1).cloned().unwrap_or_default();
    assert!(
        core_line.contains("m0") && core_line.contains("m2"),
        "{core_line}"
    );
    let direct = checker.dead(0).expect("asks");
    let names: Vec<&str> = direct
        .core()
        .expect("no case")
        .members()
        .iter()
        .map(|m| m.name())
        .collect();
    assert_eq!(
        names,
        [
            "statute dead: precondition 0 is true",
            "statute dead: precondition 2 is true"
        ]
    );
}
