//! Tests of the exact LTL / CTL / CTL* answers. Expected values are worked
//! out by hand from the definitions of the operators on the small systems
//! below.

use super::exact::{
    MAX_FORMULA_DEPTH, check_ctl_star_by_labelling, try_check_ctl, try_check_ctl_star,
    try_check_ltl,
};
use crate::{
    CtlFormula, CtlStarFormula, CtlStarPathFormula, LtlFormula, TemporalState, TransitionSystem,
    try_verify_ctl, try_verify_ltl, verify_ctl, verify_ctl_star, verify_ltl,
};
use proptest::prelude::*;

fn state(id: &str, props: &[&str]) -> TemporalState {
    props
        .iter()
        .fold(TemporalState::new(id), |s, p| s.with_proposition(*p))
}

fn system(states: &[(&str, &[&str])], edges: &[(&str, &str)], initial: &str) -> TransitionSystem {
    let mut t = TransitionSystem::new();
    for (id, props) in states {
        t.add_state(state(id, props));
    }
    for (a, b) in edges {
        t.add_transition(*a, *b);
    }
    t.add_initial_state(initial);
    t
}

fn p() -> LtlFormula {
    LtlFormula::atom("p")
}

fn sp() -> CtlStarFormula {
    CtlStarFormula::Atom("p".to_string())
}

fn sq() -> CtlStarFormula {
    CtlStarFormula::Atom("q".to_string())
}

fn path(f: CtlStarFormula) -> CtlStarPathFormula {
    CtlStarPathFormula::state(f)
}

/// 0.1.6 short-circuited on a revisited state and answered true.
#[test]
fn a_looping_state_with_p_violates_globally_not_p() {
    let s = system(&[("s0", &["p"])], &[("s0", "s0")], "s0");
    let never_p = LtlFormula::always(LtlFormula::not(p()));
    assert!(!verify_ltl(&s, &never_p));
    assert!(verify_ltl(&s, &LtlFormula::always(p())));
    let result = try_check_ltl(&s, &never_p).expect("checkable");
    assert!(result.counterexample.is_some());
}

/// 0.1.6 shared the visited set between siblings: AF p was false on the
/// diamond.
#[test]
fn af_holds_on_a_diamond() {
    let s = system(
        &[("s0", &[]), ("s1", &[]), ("s2", &[]), ("s3", &["p"])],
        &[
            ("s0", "s1"),
            ("s0", "s2"),
            ("s1", "s3"),
            ("s2", "s3"),
            ("s3", "s3"),
        ],
        "s0",
    );
    assert!(verify_ctl(
        &s,
        &CtlFormula::all_eventually(CtlFormula::atom("p"))
    ));
    assert!(!verify_ctl(
        &s,
        &CtlFormula::exists_always(CtlFormula::not(CtlFormula::atom("p")))
    ));
    let star = CtlStarFormula::All(Box::new(CtlStarPathFormula::eventually(path(sp()))));
    assert!(verify_ctl_star(&s, &star));
}

/// A deadlock repeats forever: `F p` fails in a state without p, `G not p`
/// holds.
#[test]
fn a_deadlock_stays_in_its_last_state() {
    let s = system(&[("s0", &[])], &[], "s0");
    assert!(!verify_ltl(&s, &LtlFormula::eventually(p())));
    assert!(verify_ltl(&s, &LtlFormula::always(LtlFormula::not(p()))));
    assert!(!verify_ctl(
        &s,
        &CtlFormula::exists_eventually(CtlFormula::atom("p"))
    ));
}

#[test]
fn branching_separates_a_from_e() {
    let s = system(
        &[("s0", &[]), ("s1", &["p"]), ("s2", &[])],
        &[("s0", "s1"), ("s0", "s2"), ("s1", "s1"), ("s2", "s2")],
        "s0",
    );
    assert!(!verify_ltl(&s, &LtlFormula::eventually(p())));
    assert!(!verify_ctl(
        &s,
        &CtlFormula::all_eventually(CtlFormula::atom("p"))
    ));
    assert!(verify_ctl(
        &s,
        &CtlFormula::exists_eventually(CtlFormula::atom("p"))
    ));
}

/// Genuine CTL*: `A FG p` is not CTL. From s0 the path that stays in s0
/// never reaches p.
#[test]
fn a_fg_p_is_decided_as_ctl_star() {
    let s = system(
        &[("s0", &[]), ("s1", &["p"])],
        &[("s0", "s0"), ("s0", "s1"), ("s1", "s1")],
        "s0",
    );
    let fg = CtlStarPathFormula::eventually(CtlStarPathFormula::always(path(sp())));
    let a = CtlStarFormula::All(Box::new(fg.clone()));
    let e = CtlStarFormula::Exists(Box::new(fg));
    assert!(super::bdd::ctl_star_to_ctl(&a).is_none());
    let a_result = try_check_ctl_star(&s, &a).expect("checkable");
    assert!(!a_result.holds);
    assert_eq!(a_result.satisfying_states, ["s1"]);
    let e_result = try_check_ctl_star(&s, &e).expect("checkable");
    assert!(e_result.holds);
    assert_eq!(e_result.satisfying_states, ["s0", "s1"]);
}

/// `A GF p` on a ring that alternates, `A FG p` on the same ring fails.
#[test]
fn gf_and_fg_on_a_ring() {
    let ring = system(
        &[("s0", &["p"]), ("s1", &[])],
        &[("s0", "s1"), ("s1", "s0")],
        "s0",
    );
    let gf = CtlStarPathFormula::always(CtlStarPathFormula::eventually(path(sp())));
    let fg = CtlStarPathFormula::eventually(CtlStarPathFormula::always(path(sp())));
    assert!(verify_ctl_star(
        &ring,
        &CtlStarFormula::All(Box::new(gf.clone()))
    ));
    assert!(verify_ctl_star(
        &ring,
        &CtlStarFormula::Exists(Box::new(gf))
    ));
    assert!(!verify_ctl_star(
        &ring,
        &CtlStarFormula::Exists(Box::new(fg))
    ));
}

/// `E (F p and F q)`: no single path of the first system visits both a
/// p-state and a q-state, although `EF p and EF q` holds.
#[test]
fn e_conjunction_of_eventualities_needs_one_path() {
    let both = CtlStarPathFormula::And(
        Box::new(CtlStarPathFormula::eventually(path(sp()))),
        Box::new(CtlStarPathFormula::eventually(path(sq()))),
    );
    let formula = CtlStarFormula::Exists(Box::new(both));
    let split = system(
        &[("s0", &[]), ("s1", &["p"]), ("s2", &["q"]), ("s3", &[])],
        &[
            ("s0", "s1"),
            ("s0", "s2"),
            ("s1", "s3"),
            ("s2", "s3"),
            ("s3", "s3"),
        ],
        "s0",
    );
    let ef_and_ef = CtlFormula::and(
        CtlFormula::exists_eventually(CtlFormula::atom("p")),
        CtlFormula::exists_eventually(CtlFormula::atom("q")),
    );
    assert!(verify_ctl(&split, &ef_and_ef));
    assert!(!verify_ctl_star(&split, &formula));

    let chain = system(
        &[("s0", &[]), ("s1", &["p"]), ("s2", &["q"]), ("s3", &[])],
        &[("s0", "s1"), ("s1", "s2"), ("s2", "s3"), ("s3", "s3")],
        "s0",
    );
    assert!(verify_ctl_star(&chain, &formula));
}

/// A state subformula inside a path formula: `A G (p -> E F q)` mixed
/// with a non-CTL conjunct.
#[test]
fn nested_state_formulas_inside_path_formulas() {
    let s = system(
        &[("s0", &["p"]), ("s1", &["q"]), ("s2", &[])],
        &[("s0", "s1"), ("s1", "s2"), ("s2", "s2")],
        "s0",
    );
    // E F q holds at s0 and s1, not at s2.
    let ef_q = CtlStarFormula::Exists(Box::new(CtlStarPathFormula::eventually(path(sq()))));
    let guarded = CtlStarPathFormula::always(path(CtlStarFormula::Implies(
        Box::new(sp()),
        Box::new(ef_q),
    )));
    let non_ctl = CtlStarPathFormula::eventually(CtlStarPathFormula::always(path(
        CtlStarFormula::Not(Box::new(sq())),
    )));
    let formula = CtlStarFormula::All(Box::new(CtlStarPathFormula::And(
        Box::new(guarded),
        Box::new(non_ctl),
    )));
    assert!(verify_ctl_star(&s, &formula));
    // Strengthen: every state must satisfy E F q: false at s2.
    let ef_q = CtlStarFormula::Exists(Box::new(CtlStarPathFormula::eventually(path(sq()))));
    let all_ef = CtlStarFormula::All(Box::new(CtlStarPathFormula::always(path(ef_q))));
    assert!(!verify_ctl_star(&s, &all_ef));
}

/// A proposition that happens to carry the name of a label the procedure
/// would pick is not confused with it.
#[test]
fn label_names_never_collide_with_propositions() {
    let hostile = "\u{1}ctl*:0";
    let s = system(
        &[("s0", &[hostile]), ("s1", &["p"])],
        &[("s0", "s1"), ("s1", "s1")],
        "s0",
    );
    // E (F (A G p)) with a fresh atom for `A G p` (true only at s1).
    let ag_p = CtlStarFormula::All(Box::new(CtlStarPathFormula::always(path(sp()))));
    let f = CtlStarFormula::Exists(Box::new(CtlStarPathFormula::And(
        Box::new(CtlStarPathFormula::eventually(path(ag_p))),
        Box::new(CtlStarPathFormula::eventually(path(CtlStarFormula::Atom(
            hostile.to_string(),
        )))),
    )));
    assert!(
        check_ctl_star_by_labelling(&s, &f)
            .expect("checkable")
            .holds
    );
}

#[test]
fn unanswerable_questions_are_errors_not_answers() {
    let empty = TransitionSystem::new();
    assert!(try_verify_ltl(&empty, &p()).is_err());
    assert!(!verify_ltl(&empty, &p()));
    assert!(try_verify_ctl(&empty, &CtlFormula::atom("p")).is_err());
    assert!(try_check_ctl_star(&empty, &sp()).is_err());
    // An initial state that is not a state.
    let mut ghost = system(&[("s0", &["p"])], &[("s0", "s0")], "s0");
    ghost.add_initial_state("nowhere");
    assert!(try_verify_ltl(&ghost, &p()).is_err());
    assert!(!verify_ctl(&ghost, &CtlFormula::atom("p")));
    // A formula nested beyond the limit.
    let s = system(&[("s0", &["p"])], &[("s0", "s0")], "s0");
    let mut deep = p();
    for _ in 0..(MAX_FORMULA_DEPTH + 10) {
        deep = LtlFormula::not(deep);
    }
    assert!(try_check_ltl(&s, &deep).is_err());
    assert!(!verify_ltl(&s, &deep));
}

/// The nested depth-first search is iterative: a very long chain does not
/// overflow the stack.
#[test]
fn a_very_long_chain_does_not_overflow_the_stack() {
    let n = 100_000usize;
    let mut s = TransitionSystem::new();
    for i in 0..n {
        s.add_state(state(&format!("s{i}"), &["p"]));
        let next = if i + 1 == n { i } else { i + 1 };
        s.add_transition(format!("s{i}"), format!("s{next}"));
    }
    s.add_initial_state("s0");
    assert!(verify_ltl(&s, &LtlFormula::always(p())));
    assert!(!verify_ltl(
        &s,
        &LtlFormula::eventually(LtlFormula::not(p()))
    ));
}

// ----------------------------------------------------------- differential

fn arb_system() -> impl Strategy<Value = TransitionSystem> {
    (1usize..5)
        .prop_flat_map(|n| {
            (
                Just(n),
                proptest::collection::vec((any::<bool>(), any::<bool>()), n),
                proptest::collection::vec((0..n, 0..n), 0..(2 * n + 1)),
            )
        })
        .prop_map(|(n, labels, edges)| {
            let mut t = TransitionSystem::new();
            for (i, (hp, hq)) in labels.iter().enumerate() {
                let mut s = TemporalState::new(format!("s{i}"));
                if *hp {
                    s = s.with_proposition("p");
                }
                if *hq {
                    s = s.with_proposition("q");
                }
                t.add_state(s);
            }
            for (a, b) in edges {
                t.add_transition(format!("s{a}"), format!("s{b}"));
            }
            t.add_initial_state("s0");
            let _ = n;
            t
        })
}

fn arb_ctl() -> impl Strategy<Value = CtlFormula> {
    let leaf = prop_oneof![Just(CtlFormula::atom("p")), Just(CtlFormula::atom("q")),];
    leaf.prop_recursive(3, 12, 2, |inner| {
        prop_oneof![
            inner.clone().prop_map(CtlFormula::not),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| CtlFormula::and(a, b)),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| CtlFormula::or(a, b)),
            inner.clone().prop_map(CtlFormula::exists_next),
            inner.clone().prop_map(CtlFormula::all_next),
            inner.clone().prop_map(CtlFormula::exists_eventually),
            inner.clone().prop_map(CtlFormula::all_eventually),
            inner.clone().prop_map(CtlFormula::exists_always),
            inner.clone().prop_map(CtlFormula::all_always),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| CtlFormula::exists_until(a, b)),
            (inner.clone(), inner).prop_map(|(a, b)| CtlFormula::all_until(a, b)),
        ]
    })
}

fn ctl_as_star(f: &CtlFormula) -> CtlStarFormula {
    use CtlStarPathFormula as P;
    let st = |g: &CtlFormula| Box::new(P::state(ctl_as_star(g)));
    let e = |p: P| CtlStarFormula::Exists(Box::new(p));
    let a = |p: P| CtlStarFormula::All(Box::new(p));
    match f {
        CtlFormula::Atom(x) => CtlStarFormula::Atom(x.clone()),
        CtlFormula::Not(g) => CtlStarFormula::Not(Box::new(ctl_as_star(g))),
        CtlFormula::And(x, y) => {
            CtlStarFormula::And(Box::new(ctl_as_star(x)), Box::new(ctl_as_star(y)))
        }
        CtlFormula::Or(x, y) => {
            CtlStarFormula::Or(Box::new(ctl_as_star(x)), Box::new(ctl_as_star(y)))
        }
        CtlFormula::Implies(x, y) => {
            CtlStarFormula::Implies(Box::new(ctl_as_star(x)), Box::new(ctl_as_star(y)))
        }
        CtlFormula::ExistsNext(g) => e(P::Next(st(g))),
        CtlFormula::AllNext(g) => a(P::Next(st(g))),
        CtlFormula::ExistsEventually(g) => e(P::Eventually(st(g))),
        CtlFormula::AllEventually(g) => a(P::Eventually(st(g))),
        CtlFormula::ExistsAlways(g) => e(P::Always(st(g))),
        CtlFormula::AllAlways(g) => a(P::Always(st(g))),
        CtlFormula::ExistsUntil(x, y) => e(P::Until(st(x), st(y))),
        CtlFormula::AllUntil(x, y) => a(P::Until(st(x), st(y))),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Two independent engines agree: the BDD fixpoints for CTL, and the
    /// labelling reduction through Büchi automata for the same formula
    /// written as CTL*, in every state of random systems.
    #[test]
    fn labelling_agrees_with_the_symbolic_engine(s in arb_system(), f in arb_ctl()) {
        let symbolic = try_check_ctl(&s, &f).expect("checkable");
        let labelled = check_ctl_star_by_labelling(&s, &ctl_as_star(&f)).expect("checkable");
        prop_assert_eq!(symbolic.satisfying_states, labelled.satisfying_states);
        prop_assert_eq!(symbolic.holds, labelled.holds);
    }

    /// LTL `G p`, `F p` and `p U q` agree with the CTL reading on systems
    /// where the answer is the same for all paths: A G p, A F p, A[p U q].
    #[test]
    fn ltl_agrees_with_the_universal_ctl_reading(s in arb_system()) {
        let ap = || CtlFormula::atom("p");
        let aq = || CtlFormula::atom("q");
        let (lp, lq) = (LtlFormula::atom("p"), LtlFormula::atom("q"));
        let pairs = [
            (LtlFormula::always(lp.clone()), CtlFormula::all_always(ap())),
            (LtlFormula::eventually(lp.clone()), CtlFormula::all_eventually(ap())),
            (LtlFormula::until(lp, lq), CtlFormula::all_until(ap(), aq())),
        ];
        for (ltl, ctl) in pairs {
            prop_assert_eq!(
                try_verify_ltl(&s, &ltl).expect("checkable"),
                try_verify_ctl(&s, &ctl).expect("checkable"),
                "{:?} vs {:?}", ltl, ctl
            );
        }
    }
}
