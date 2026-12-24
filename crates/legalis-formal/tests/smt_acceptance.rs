//! The acceptance cases of the plan for the SMT back end.
#![cfg(feature = "smt")]

use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use legalis_core::formal::{Evidence, Trust, Truth, Verdict, replay};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_formal::smt::{
    Finding, Minimality, Recheck, Requirement, ScriptVerdict, SmtChecker, SmtEngine, SmtLimits,
    UnknownReason, WorkerGauge,
};

fn statute(id: &str, preconditions: Vec<Condition>) -> Statute {
    let mut s = Statute::new(id, id, Effect::new(EffectType::Grant, id));
    for p in preconditions {
        s = s.with_precondition(p);
    }
    s
}

#[test]
fn the_dead_statute_has_the_core_first_and_third_with_witnesses() {
    let s = statute(
        "s",
        vec![
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
            Condition::income(ComparisonOp::LessThan, 10),
            Condition::age(ComparisonOp::LessThan, 16),
        ],
    );
    let checker = SmtChecker::new(std::slice::from_ref(&s), SmtEngine::default()).expect("lowers");
    let answer = checker.dead(0).expect("asks");
    let core = answer.core().expect("no case exists");
    let members: Vec<&Requirement> = core.members().iter().map(|m| m.requirement()).collect();
    assert_eq!(
        members,
        [
            &Requirement::Precondition {
                statute: 0,
                index: 0,
                value: true
            },
            &Requirement::Precondition {
                statute: 0,
                index: 2,
                value: true
            },
        ]
    );
    assert_eq!(core.recheck(), &Recheck::Unsat);
    assert!(core.is_minimal());
    // Each witness shows the other member alone can hold, through the
    // evaluator itself.
    for (member, other) in core.members().iter().zip([2usize, 0]) {
        let Minimality::Shown(w) = member.minimality() else {
            panic!("{:?}", member.minimality());
        };
        assert_eq!(s.preconditions[other].evaluate(w.case()), Ok(true));
        assert_ne!(
            s.preconditions[if other == 0 { 2 } else { 0 }].evaluate(w.case()),
            Ok(true)
        );
    }
    // "Dead" holds as the solver's word: reported, never established.
    let certificate = answer.certificate().expect("a statement exists");
    assert_eq!(certificate.verdict(), Verdict::Holds);
    assert_eq!(certificate.trust(), Trust::SolverReported);
    assert!(!answer.is_established());
    let Evidence::SolverReported {
        core: names,
        witnesses,
        ..
    } = certificate.evidence()
    else {
        panic!("{:?}", certificate.evidence());
    };
    assert_eq!(names.len(), 2);
    assert_eq!(witnesses.len(), 2);
    // The same statute can fail to apply, with a replayed case.
    let fails = checker.can_fail_to_apply(0).expect("asks");
    assert!(fails.is_established());
}

/// `pigeons` pigeons into `holes` holes, as the preconditions of one
/// statute: every pigeon is in a hole, no two share one.
fn pigeonhole(pigeons: usize, holes: usize) -> Statute {
    let hole = |k: usize| format!("h{k}");
    let mut conditions = Vec::new();
    for i in 0..pigeons {
        conditions.push(Condition::SetMembership {
            attribute: format!("p{i}"),
            values: (0..holes).map(hole).collect(),
            negated: false,
        });
    }
    for i in 0..pigeons {
        for j in i + 1..pigeons {
            for k in 0..holes {
                conditions.push(Condition::Not(Box::new(
                    Condition::attribute_equals(format!("p{i}"), hole(k))
                        .and(Condition::attribute_equals(format!("p{j}"), hole(k))),
                )));
            }
        }
    }
    statute("php", conditions)
}

#[test]
fn pigeonhole_under_a_conflict_limit_of_one_is_unknown() {
    let engine = SmtEngine::new(SmtLimits::default().with_conflicts(1));
    let checker = SmtChecker::new(&[pigeonhole(8, 7)], engine).expect("lowers");
    let answer = checker.dead(0).expect("asks");
    assert_eq!(answer.unknown(), Some(&UnknownReason::Solver), "{answer:?}");
    let certificate = answer.certificate().expect("a statement exists");
    assert_eq!(certificate.verdict(), Verdict::Open);
    assert_eq!(certificate.trust(), Trust::Unknown);
    assert!(!answer.is_established());
}

#[test]
fn a_small_pigeonhole_is_reported_dead_with_every_member_needed() {
    let checker = SmtChecker::new(&[pigeonhole(3, 2)], SmtEngine::default()).expect("lowers");
    let answer = checker.dead(0).expect("asks");
    let core = answer.core().expect("no case exists");
    assert_eq!(core.recheck(), &Recheck::Unsat);
    // Every hole constraint and every membership is needed.
    assert_eq!(core.members().len(), 3 + 3 * 2);
    assert!(core.is_minimal(), "{core:?}");
}

/// The spike's script on which OxiZ's branch and bound ignores every
/// limit (66 s against a 1 s timeout).
const HANG: &str = "(set-option :timeout 1000)(set-logic QF_LIA)(declare-const x0 Int)\
    (declare-const x2 Int)(declare-const x3 Int)(declare-const s0 Int)\
    (assert (or (> x0 3) (= (+ (* 4 x0) (* 2 x3) (* 2 x2)) 5)))(assert (< x0 13))\
    (assert (>= x3 9))(assert (= s0 1))(check-sat)";

#[test]
fn the_hanging_script_is_unknown_from_the_watchdog_in_bounded_time() {
    let limits = SmtLimits::default()
        .with_timeout(Duration::from_millis(1000))
        .with_grace(Duration::from_millis(500))
        .with_max_abandoned(1);
    let engine = SmtEngine::new(limits).with_gauge(Arc::new(WorkerGauge::new()));
    let started = Instant::now();
    let out = engine.run_script(HANG);
    let waited = started.elapsed();
    assert!(
        matches!(
            out.verdict(),
            ScriptVerdict::Unknown(UnknownReason::Watchdog { .. })
        ),
        "{out:?}"
    );
    assert!(waited < Duration::from_secs(5), "{waited:?}");
    assert_eq!(engine.abandoned_workers(), 1);
    // The abandoned worker still runs: the next call is refused at once.
    let started = Instant::now();
    let next = engine.run_script("(declare-const b Bool)(assert b)(check-sat)");
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(
        next.verdict(),
        &ScriptVerdict::Unknown(UnknownReason::TooManyAbandoned { running: 1 })
    );
    // An engine on another gauge is not blocked.
    let other = SmtEngine::default().with_gauge(Arc::new(WorkerGauge::new()));
    assert_eq!(
        other
            .run_script("(declare-const b Bool)(assert b)(check-sat)")
            .verdict(),
        &ScriptVerdict::Sat
    );
}

#[test]
fn engines_made_separately_share_the_bound_of_the_process() {
    // Every engine made with `new` counts on the gauge of the process: a
    // fresh engine per question does not reset the bound.
    let limits = SmtLimits::default()
        .with_timeout(Duration::from_millis(300))
        .with_grace(Duration::from_millis(100))
        .with_max_abandoned(1);
    let first = SmtEngine::new(limits.clone());
    let out = first.run_script(HANG);
    assert!(
        matches!(
            out.verdict(),
            ScriptVerdict::Unknown(UnknownReason::Watchdog { .. })
        ),
        "{out:?}"
    );
    let second = SmtEngine::new(limits);
    assert!(Arc::ptr_eq(first.gauge(), second.gauge()));
    assert_eq!(second.abandoned_workers(), 1);
    assert_eq!(
        second
            .run_script("(declare-const b Bool)(assert b)(check-sat)")
            .verdict(),
        &ScriptVerdict::Unknown(UnknownReason::TooManyAbandoned { running: 1 })
    );
}

#[test]
fn concurrent_calls_never_start_more_workers_than_the_bound() {
    // Six callers at once on hanging scripts, two worker slots: at most
    // two workers ever live (and so at most two are abandoned); the others
    // wait for a slot and answer "unknown" when none comes back.
    let gauge = Arc::new(WorkerGauge::new());
    let limits = SmtLimits::default()
        .with_timeout(Duration::from_millis(300))
        .with_grace(Duration::from_millis(100))
        .with_max_abandoned(8)
        .with_max_workers(2);
    let engine = SmtEngine::new(limits).with_gauge(Arc::clone(&gauge));
    let barrier = Arc::new(Barrier::new(6));
    let callers: Vec<_> = (0..6)
        .map(|_| {
            let engine = engine.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                engine.run_script(HANG).verdict().clone()
            })
        })
        .collect();
    let verdicts: Vec<ScriptVerdict> = callers
        .into_iter()
        .map(|c| c.join().expect("the caller returns"))
        .collect();
    assert!(gauge.live() <= 2, "{} live", gauge.live());
    assert!(gauge.abandoned() <= 2, "{} abandoned", gauge.abandoned());
    let watchdog = verdicts
        .iter()
        .filter(|v| matches!(v, ScriptVerdict::Unknown(UnknownReason::Watchdog { .. })))
        .count();
    let busy = verdicts
        .iter()
        .filter(|v| {
            matches!(
                v,
                ScriptVerdict::Unknown(UnknownReason::TooManyWorkers { limit: 2, .. })
            )
        })
        .count();
    assert!(watchdog <= 2, "{verdicts:?}");
    assert_eq!(watchdog + busy, 6, "{verdicts:?}");
}

#[test]
fn a_case_is_always_replayed_and_established() {
    let s = statute(
        "vote",
        vec![
            Condition::age(ComparisonOp::GreaterOrEqual, 18),
            Condition::attribute_equals("citizen", "yes"),
        ],
    );
    let checker = SmtChecker::new(std::slice::from_ref(&s), SmtEngine::default()).expect("lowers");
    let answer = checker.can_apply(0).expect("asks");
    let Finding::Case(w) = answer.finding() else {
        panic!("{:?}", answer.finding());
    };
    assert_eq!(
        replay(std::slice::from_ref(&s), w.case()),
        vec![Truth::True]
    );
    let certificate = answer.certificate().expect("a statement exists");
    assert_eq!(certificate.trust(), Trust::EvaluatorReplayed);
    assert!(certificate.check_witness(&[s]).expect("binds"));
    assert_eq!(answer.slices().len(), 2, "age and citizen share no fact");
}
