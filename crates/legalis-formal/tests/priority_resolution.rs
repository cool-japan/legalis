//! Priority between conflicting statutes: the principles, chains, ties,
//! classes of cases and limits.
#![cfg(feature = "smt")]

use std::collections::HashMap;

use legalis_core::{
    AttributeBasedContext, ComparisonOp, Condition, ConflictReason, ConflictResolution, Effect,
    EffectType, NaiveDate, Statute, StatuteConflictAnalyzer, TemporalValidity,
};
use legalis_formal::smt::priority::{
    Fate, Optimality, Outcome, Precedence, Principle, PriorityAnswer, PriorityOptions,
    PriorityResolver, Resolution, SpecificityMode, SpecificityRelation, Stage, StallCause,
};
use legalis_formal::smt::{Requirement, SmtEngine, SmtLimits, UnknownReason};

fn statute(id: &str, effect: EffectType, what: &str) -> Statute {
    Statute::new(id, id, Effect::new(effect, what))
}

fn dated(s: Statute, y: i32, m: u32, d: u32) -> Statute {
    let day = NaiveDate::from_ymd_opt(y, m, d).unwrap_or_default();
    s.with_temporal_validity(TemporalValidity::new().with_effective_date(day))
}

fn case(pairs: &[(&str, &str)]) -> AttributeBasedContext {
    AttributeBasedContext::new(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect::<HashMap<_, _>>(),
    )
}

fn resolve(
    statutes: &[Statute],
    ctx: &AttributeBasedContext,
    options: &PriorityOptions,
) -> PriorityAnswer {
    let resolver = PriorityResolver::new(statutes, SmtEngine::default()).expect("lowered");
    resolver.resolve_case(ctx, options).expect("asked")
}

fn resolution(answer: &PriorityAnswer) -> &Resolution {
    answer
        .resolution()
        .unwrap_or_else(|| panic!("not resolved: {:?}", answer.outcome()))
}

fn yields(r: &Resolution, statute: usize) -> Vec<(usize, Principle)> {
    match r.fate(statute) {
        Some(Fate::Yields(y)) => y.iter().map(|y| (y.to(), y.principle())).collect(),
        other => panic!("statute {statute} does not yield: {other:?}"),
    }
}

/// The general rule: adults may hold a licence. The special rule: adults
/// with a conviction may not.
fn general_and_special() -> Vec<Statute> {
    vec![
        statute("general", EffectType::Grant, "licence")
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        statute("special", EffectType::Revoke, "licence")
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
            .with_precondition(Condition::has_attribute("convicted")),
    ]
}

#[test]
fn a_special_rule_against_a_general_rule_only_the_general_rule_yields() {
    let statutes = general_and_special();
    let ctx = case(&[("age", "40"), ("convicted", "yes")]);
    let answer = resolve(&statutes, &ctx, &PriorityOptions::default());
    let r = resolution(&answer);
    assert_eq!(yields(r, 0), vec![(1, Principle::Specialis)]);
    assert_eq!(r.fate(1), Some(&Fate::Prevails));
    assert_eq!(r.yielding().len(), 1);
    assert_eq!(r.optimality(), Some(Optimality::Enumerated));
    assert_eq!(r.components()[0].kept(), &[1]);
    assert!(answer.is_established());
    // The heuristic resolver agrees here: only specificity separates them.
    assert_eq!(
        StatuteConflictAnalyzer::resolve(&statutes[0], &statutes[1]),
        ConflictResolution::SecondPrevails(ConflictReason::Specificity)
    );
    // Without the conviction only the general rule applies: no conflict.
    let answer = resolve(
        &statutes,
        &case(&[("age", "40")]),
        &PriorityOptions::default(),
    );
    let r = resolution(&answer);
    assert!(r.fates().is_empty() && r.comparisons().is_empty());
}

#[test]
fn derived_specificity_also_lets_the_general_rule_yield_but_rests_on_the_solver() {
    let statutes = general_and_special();
    let ctx = case(&[("age", "40"), ("convicted", "yes")]);
    let options = PriorityOptions::default().with_specificity(SpecificityMode::Derived);
    let answer = resolve(&statutes, &ctx, &options);
    let r = resolution(&answer);
    assert_eq!(yields(r, 0), vec![(1, Principle::Specialis)]);
    let c = &r.comparisons()[0];
    let derived = c.specificity().expect("asked");
    assert_eq!(
        derived.relation(),
        &SpecificityRelation::MoreSpecific {
            narrower: 1,
            wider: 0
        }
    );
    // "The special rule applies only where the general one does" is the
    // solver's word; the converse is refuted by a replayed case.
    assert!(derived.first_within_second().core().is_none());
    assert!(derived.first_within_second().witness().is_some());
    assert!(derived.second_within_first().core().is_some());
    assert!(c.rests_on_solver());
    assert!(!answer.is_established());
    assert!(answer.solves() > 2);
}

#[test]
fn derived_specificity_of_unrelated_rules_falls_through_to_lex_posterior() {
    // Neither scope contains the other: the standing count would call the
    // second one more specific; the derived notion does not.
    let statutes = vec![
        dated(
            statute("old", EffectType::Grant, "aid")
                .with_precondition(Condition::has_attribute("resident")),
            2001,
            1,
            1,
        ),
        dated(
            statute("new", EffectType::Revoke, "aid")
                .with_precondition(Condition::has_attribute("student"))
                .with_precondition(Condition::age(ComparisonOp::LessThan, 30)),
            2010,
            1,
            1,
        ),
    ];
    let ctx = case(&[
        ("resident", "y"),
        ("student", "y"),
        ("age", "20"),
        ("current_date", "2020-01-01"),
    ]);
    let derived = PriorityOptions::default().with_specificity(SpecificityMode::Derived);
    let answer = resolve(&statutes, &ctx, &derived);
    let r = resolution(&answer);
    assert_eq!(
        r.comparisons()[0]
            .specificity()
            .map(|d| d.relation().clone()),
        Some(SpecificityRelation::Incomparable)
    );
    assert_eq!(yields(r, 0), vec![(1, Principle::Posterior)]);
    // Incomparable rests on two replayed cases only.
    assert!(!r.comparisons()[0].rests_on_solver());
    assert!(answer.is_established());
    // With the standing count, lex specialis decides first.
    let answer = resolve(&statutes, &ctx, &PriorityOptions::default());
    assert_eq!(
        yields(resolution(&answer), 0),
        vec![(1, Principle::Specialis)]
    );
}

#[test]
fn a_superior_rule_against_a_later_rule_the_superior_rule_prevails() {
    let statutes = vec![
        dated(statute("federal", EffectType::Grant, "permit"), 1990, 1, 1)
            .with_jurisdiction("Federal"),
        dated(statute("state", EffectType::Revoke, "permit"), 2020, 1, 1)
            .with_jurisdiction("State-CA"),
    ];
    let ctx = case(&[("current_date", "2024-06-01")]);
    let answer = resolve(&statutes, &ctx, &PriorityOptions::default());
    let r = resolution(&answer);
    assert_eq!(r.fate(0), Some(&Fate::Prevails));
    assert_eq!(yields(r, 1), vec![(0, Principle::Superior)]);
    assert!(answer.is_established());
    // The heuristic resolver tries the later date first and disagrees.
    assert_eq!(
        StatuteConflictAnalyzer::resolve(&statutes[0], &statutes[1]),
        ConflictResolution::SecondPrevails(ConflictReason::TemporalPrecedence)
    );
}

#[test]
fn lex_posterior_decides_between_equals() {
    let statutes = vec![
        dated(
            statute("early", EffectType::Obligation, "report"),
            2000,
            1,
            1,
        ),
        dated(
            statute("late", EffectType::Prohibition, "report"),
            2005,
            1,
            1,
        ),
    ];
    let answer = resolve(
        &statutes,
        &case(&[("current_date", "2010-01-01")]),
        &PriorityOptions::default(),
    );
    let r = resolution(&answer);
    assert_eq!(yields(r, 0), vec![(1, Principle::Posterior)]);
    assert_eq!(r.fate(1), Some(&Fate::Prevails));
}

#[test]
fn a_three_way_chain_revives_the_lowest_rule() {
    // federal (Grant) opposes state (Revoke); state opposes local (Grant);
    // federal and local do not oppose each other.
    let statutes = vec![
        statute("federal", EffectType::Grant, "permit").with_jurisdiction("Federal"),
        statute("state", EffectType::Revoke, "permit").with_jurisdiction("State-NY"),
        statute("local", EffectType::Grant, "permit").with_jurisdiction("Local"),
    ];
    let answer = resolve(&statutes, &case(&[]), &PriorityOptions::default());
    let r = resolution(&answer);
    assert_eq!(r.fate(0), Some(&Fate::Prevails));
    assert_eq!(yields(r, 1), vec![(0, Principle::Superior)]);
    // The state rule is set aside, so nothing that stays opposes the local
    // one.
    assert_eq!(r.fate(2), Some(&Fate::Prevails));
    assert_eq!(r.components().len(), 1);
    assert_eq!(r.components()[0].strata(), &[vec![0], vec![1], vec![2]]);
    assert_eq!(r.components()[0].best(), &[1, 0, 1]);
    // Pair by pair, the heuristic resolver lets the state rule beat the
    // local one.
    assert_eq!(
        StatuteConflictAnalyzer::resolve(&statutes[1], &statutes[2]),
        ConflictResolution::FirstPrevails(ConflictReason::Hierarchy)
    );
}

#[test]
fn a_three_way_chain_of_different_principles() {
    // top (federal) over mid by superior; mid over low by specialis; low
    // and a fourth rule of the same standing tie.
    let statutes = vec![
        statute("top", EffectType::Grant, "x").with_jurisdiction("Federal"),
        statute("mid", EffectType::Revoke, "x")
            .with_jurisdiction("State-NY")
            .with_precondition(Condition::has_attribute("a"))
            .with_precondition(Condition::has_attribute("b")),
        statute("low", EffectType::Grant, "x")
            .with_jurisdiction("State-NY")
            .with_precondition(Condition::has_attribute("a")),
        statute("rival", EffectType::Revoke, "x")
            .with_jurisdiction("State-NY")
            .with_precondition(Condition::has_attribute("b")),
    ];
    let ctx = case(&[("a", "1"), ("b", "1")]);
    let answer = resolve(&statutes, &ctx, &PriorityOptions::default());
    let r = resolution(&answer);
    assert_eq!(r.fate(0), Some(&Fate::Prevails));
    // mid yields to top (superior); low would yield to mid (specialis) but
    // mid is set aside; rival yields to top (superior); low is kept.
    assert_eq!(yields(r, 1), vec![(0, Principle::Superior)]);
    assert_eq!(yields(r, 3), vec![(0, Principle::Superior)]);
    assert_eq!(r.fate(2), Some(&Fate::Prevails));
    let mid_low = r
        .comparisons()
        .iter()
        .find(|c| (c.first(), c.second()) == (1, 2))
        .map(|c| c.precedence().clone());
    assert_eq!(
        mid_low,
        Some(Precedence::Prevails {
            winner: 1,
            loser: 2,
            principle: Principle::Specialis
        })
    );
    let low_rival = r
        .comparisons()
        .iter()
        .find(|c| (c.first(), c.second()) == (2, 3));
    assert!(matches!(
        low_rival.map(|c| c.precedence()),
        Some(Precedence::Tied { .. })
    ));
}

#[test]
fn a_tie_is_reported_unresolved_not_decided() {
    let statutes = vec![
        statute("a", EffectType::Grant, "z"),
        statute("b", EffectType::Revoke, "z"),
    ];
    for enumerated in [12, 0] {
        let options = PriorityOptions::default().with_max_enumerated(enumerated);
        let answer = resolve(&statutes, &case(&[]), &options);
        let r = resolution(&answer);
        assert_eq!(r.unresolved(), vec![0, 1]);
        assert_eq!(
            r.fate(0),
            Some(&Fate::Unresolved {
                tied_with: vec![1],
                undecided_above: vec![]
            })
        );
        assert!(r.yielding().is_empty());
        let expected = if enumerated == 0 {
            Optimality::SolverReported
        } else {
            Optimality::Enumerated
        };
        assert_eq!(r.optimality(), Some(expected));
        // Gatekeeper finding: a tie left unresolved was "established". It
        // is verified (when enumerated), never established.
        assert_eq!(answer.is_verified(), enumerated > 0);
        assert!(!answer.is_established());
    }
    // The heuristic resolver cannot decide it either.
    assert!(matches!(
        StatuteConflictAnalyzer::resolve(&statutes[0], &statutes[1]),
        ConflictResolution::Unresolvable(_)
    ));
}

#[test]
fn an_unrecorded_effective_day_never_decides_lex_posterior() {
    let statutes = vec![
        dated(statute("dated", EffectType::Grant, "z"), 2020, 1, 1),
        statute("undated", EffectType::Revoke, "z"),
    ];
    let answer = resolve(
        &statutes,
        &case(&[("current_date", "2021-01-01")]),
        &PriorityOptions::default(),
    );
    let r = resolution(&answer);
    assert_eq!(r.unresolved(), vec![0, 1]);
    let Precedence::Tied { reason } = r.comparisons()[0].precedence() else {
        panic!("{:?}", r.comparisons()[0]);
    };
    assert!(reason.contains("not recorded"), "{reason}");
}

fn two_and_two(with_d: bool) -> Vec<Statute> {
    // a and b tie at the top (two conditions each); b prevails over c and
    // a over d by specialis (one condition each).
    let mut statutes = vec![
        statute("a", EffectType::Grant, "z")
            .with_precondition(Condition::has_attribute("p"))
            .with_precondition(Condition::has_attribute("q")),
        statute("b", EffectType::Revoke, "z")
            .with_precondition(Condition::has_attribute("p"))
            .with_precondition(Condition::has_attribute("q")),
        statute("c", EffectType::Grant, "z").with_precondition(Condition::has_attribute("p")),
    ];
    if with_d {
        statutes.push(
            statute("d", EffectType::Revoke, "z").with_precondition(Condition::has_attribute("q")),
        );
    }
    statutes
}

#[test]
fn a_tie_below_an_unresolved_tie_stays_unresolved() {
    // Keeping a sets d aside and keeps c; keeping b sets c aside and
    // keeps d: two best resolutions, nothing decided.
    let ctx = case(&[("p", "1"), ("q", "1")]);
    let answer = resolve(&two_and_two(true), &ctx, &PriorityOptions::default());
    let r = resolution(&answer);
    assert_eq!(r.unresolved(), vec![0, 1, 2, 3]);
    assert_eq!(r.components()[0].best(), &[1, 1]);
    assert_eq!(
        r.fate(2),
        Some(&Fate::Unresolved {
            tied_with: vec![3],
            undecided_above: vec![1]
        })
    );
}

#[test]
fn a_tie_that_the_count_settles_is_not_called_a_principle() {
    // Without d, keeping a keeps c too, keeping b keeps nothing else: the
    // only best resolution sets b aside, by count.
    let ctx = case(&[("p", "1"), ("q", "1")]);
    let answer = resolve(&two_and_two(false), &ctx, &PriorityOptions::default());
    let r = resolution(&answer);
    // a and c are kept only because b is set aside by count: a ties with
    // b, and b would prevail over c.
    assert_eq!(
        r.fate(0),
        Some(&Fate::PrevailsByCount { set_aside: vec![1] })
    );
    assert_eq!(
        r.fate(1),
        Some(&Fate::SetAsideByCount { tied_with: vec![0] })
    );
    assert_eq!(
        r.fate(2),
        Some(&Fate::PrevailsByCount { set_aside: vec![1] })
    );
    assert!(r.yielding().is_empty() && r.unresolved().is_empty());
}

#[test]
fn the_fewest_set_aside_is_labelled_as_such() {
    // a ties with b and with c; b and c do not oppose each other. Every
    // best resolution sets a aside, by count, not by a principle.
    let statutes = vec![
        statute("a", EffectType::Grant, "z"),
        statute("b", EffectType::Revoke, "z"),
        statute("c", EffectType::Revoke, "z"),
    ];
    let answer = resolve(&statutes, &case(&[]), &PriorityOptions::default());
    let r = resolution(&answer);
    assert_eq!(
        r.fate(0),
        Some(&Fate::SetAsideByCount {
            tied_with: vec![1, 2]
        })
    );
    // b and c prevail only by the count, not by a principle: they say so.
    assert_eq!(
        r.fate(1),
        Some(&Fate::PrevailsByCount { set_aside: vec![0] })
    );
    assert_eq!(
        r.fate(2),
        Some(&Fate::PrevailsByCount { set_aside: vec![0] })
    );
    assert!(r.yielding().is_empty());
}

#[test]
fn an_undetermined_conflicting_statute_resolves_nothing() {
    let statutes = vec![
        statute("plain", EffectType::Grant, "z"),
        dated(statute("dated", EffectType::Revoke, "z"), 2020, 1, 1),
    ];
    // No current date: the dated statute is undetermined.
    let answer = resolve(&statutes, &case(&[]), &PriorityOptions::default());
    let Outcome::Undetermined(list) = answer.outcome() else {
        panic!("{:?}", answer.outcome());
    };
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].statute(), list[0].opposes()), (1, &[0][..]));
    assert!(!answer.is_established());
}

#[test]
fn a_class_of_cases_gives_a_replayed_witness() {
    let statutes = general_and_special();
    let resolver = PriorityResolver::new(&statutes, SmtEngine::default()).expect("lowered");
    let answer = resolver
        .resolve_class(&[0, 1], &[], &PriorityOptions::default())
        .expect("asked");
    let witness = answer.witness().expect("a case");
    assert!(
        statutes
            .iter()
            .all(|s| legalis_core::applicability::assess(s, witness.case()).applies())
    );
    let r = resolution(&answer);
    assert_eq!(yields(r, 0), vec![(1, Principle::Specialis)]);
    assert!(answer.is_established());
    // A class in which the special rule cannot apply has no case: the
    // solver's word, with its core.
    let answer = resolver
        .resolve_class(
            &[0, 1],
            &[Requirement::Precondition {
                statute: 1,
                index: 1,
                value: false,
            }],
            &PriorityOptions::default(),
        )
        .expect("asked");
    let Outcome::NoCase(found) = answer.outcome() else {
        panic!("{:?}", answer.outcome());
    };
    assert!(found.core().is_some());
    assert!(!answer.is_established());
    // A position out of range is an error, not an answer.
    assert!(
        resolver
            .resolve_class(&[0, 7], &[], &PriorityOptions::default())
            .is_err()
    );
}

#[test]
fn no_engine_slot_makes_the_whole_answer_unknown() {
    let statutes = general_and_special();
    let engine = SmtEngine::new(SmtLimits::default().with_max_abandoned(0));
    let resolver = PriorityResolver::new(&statutes, engine).expect("lowered");
    let ctx = case(&[("age", "40"), ("convicted", "yes")]);
    let answer = resolver
        .resolve_case(&ctx, &PriorityOptions::default())
        .expect("asked");
    let stalled = answer.stalled().expect("unknown");
    assert!(matches!(
        stalled.cause(),
        StallCause::Solver(UnknownReason::TooManyAbandoned { .. })
    ));
    assert_eq!(
        stalled.stage(),
        &Stage::Stratum {
            rules: vec![0, 1],
            stratum: 0,
            lower: 0,
            upper: 1
        }
    );
    // The comparison was established before the loop stopped.
    assert_eq!(stalled.comparisons().len(), 1);
    assert!(answer.resolution().is_none() && !answer.is_established());
    // The derived notion stops earlier, at the specificity question.
    let options = PriorityOptions::default().with_specificity(SpecificityMode::Derived);
    let answer = resolver.resolve_case(&ctx, &options).expect("asked");
    assert_eq!(
        answer.stalled().map(|s| s.stage()),
        Some(&Stage::Specificity {
            first: 0,
            second: 1
        })
    );
}

#[test]
fn the_solver_budget_makes_the_answer_unknown() {
    let statutes = vec![
        statute("a", EffectType::Grant, "z"),
        statute("b", EffectType::Revoke, "z"),
        statute("c", EffectType::Revoke, "z"),
    ];
    let answer = resolve(
        &statutes,
        &case(&[]),
        &PriorityOptions::default().with_max_solves(1),
    );
    let stalled = answer.stalled().expect("unknown");
    assert_eq!(stalled.cause(), &StallCause::Budget { solves: 1 });
    assert_eq!(answer.solves(), 1);
}

#[test]
fn a_decision_limit_of_one_gives_unknown_on_a_large_tie() {
    // Eight grants against eight revocations, all of the same standing: a
    // complete bipartite conflict the solver must search.
    let mut statutes = Vec::new();
    for i in 0..8 {
        statutes.push(statute(&format!("g{i}"), EffectType::Grant, "z"));
        statutes.push(statute(&format!("r{i}"), EffectType::Revoke, "z"));
    }
    let engine = SmtEngine::new(SmtLimits::default().with_decisions(1).with_conflicts(1));
    let resolver = PriorityResolver::new(&statutes, engine).expect("lowered");
    let answer = resolver
        .resolve_case(&case(&[]), &PriorityOptions::default())
        .expect("asked");
    let stalled = answer
        .stalled()
        .unwrap_or_else(|| panic!("{:?}", answer.outcome()));
    assert_eq!(stalled.cause(), &StallCause::Solver(UnknownReason::Solver));
    assert!(matches!(
        stalled.stage(),
        Stage::Stratum { .. } | Stage::Probe { .. }
    ));
    // With the default limits the same tie is resolved as unresolved.
    let answer = resolve(&statutes, &case(&[]), &PriorityOptions::default());
    let r = resolution(&answer);
    assert_eq!(r.unresolved().len(), 16);
    assert_eq!(r.components()[0].best(), &[8]);
    assert_eq!(r.optimality(), Some(Optimality::SolverReported));
}
