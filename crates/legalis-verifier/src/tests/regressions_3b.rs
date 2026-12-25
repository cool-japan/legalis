//! Regression tests for the known defects of the verifier pipeline (wave 3b-1).
//!
//! Each test shows a pretence of the 0.1.7 draft: a panic, a fabricated pass
//! or a stale cached verdict.

use crate::{
    ConstitutionalPrinciple, PrincipleCheck, StatuteVerifier, VerificationError, analyze_coverage,
};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

fn custom_ref(target: &str) -> Condition {
    Condition::Custom {
        description: format!("statute:{target}"),
    }
}

fn grant(id: &str, what: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Grant, what))
}

/// Item 1: `[A -> B, B -> A, C -> A]` made `find_cycle_path` panic.
#[test]
fn cycle_detection_does_not_panic_on_a_second_root_into_a_cycle() {
    let statutes = vec![
        grant("A", "a").with_precondition(custom_ref("B")),
        grant("B", "b").with_precondition(custom_ref("A")),
        grant("C", "c").with_precondition(custom_ref("A")),
    ];
    let outcome = std::panic::catch_unwind(|| StatuteVerifier::new().verify(&statutes));
    let result = outcome.expect("verify must not panic");
    let cycles: Vec<_> = result
        .errors
        .iter()
        .filter(|e| matches!(e, VerificationError::CircularReference { .. }))
        .collect();
    assert_eq!(cycles.len(), 1, "{:?}", result.errors);
}

/// Item 2: without a solver an unsatisfiable statute was never reported.
#[test]
fn dead_statute_is_found_without_a_solver() {
    let dead = grant("dead", "x")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
        .with_precondition(Condition::age(ComparisonOp::LessThan, 18));
    let result = StatuteVerifier::new().verify(&[dead]);
    assert!(
        result.errors.iter().any(
            |e| matches!(e, VerificationError::DeadStatute { statute_id } if statute_id == "dead")
        ),
        "{:?}",
        result.errors
    );
}

/// Item 2: coverage reported every condition satisfiable without checking.
#[test]
fn coverage_does_not_report_unsatisfiable_conditions_as_satisfiable() {
    let s = grant("s", "x").with_precondition(Condition::And(
        Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        Box::new(Condition::age(ComparisonOp::LessThan, 18)),
    ));
    let coverage = analyze_coverage(&[s]);
    assert_eq!(coverage.total_conditions, 1);
    assert_eq!(coverage.satisfiable_conditions, 0);
    assert_eq!(coverage.unsatisfiable_conditions, 1);
}

/// Item 3: one cache for three checks, keyed on id and precondition count.
#[test]
fn cache_does_not_return_a_stale_verdict_for_edited_content() {
    let verifier = StatuteVerifier::new().with_caching();
    let ok = grant("s", "x").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    assert!(verifier.verify(std::slice::from_ref(&ok)).passed);
    let dead = grant("s", "x").with_precondition(Condition::And(
        Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        Box::new(Condition::age(ComparisonOp::LessThan, 18)),
    ));
    let result = verifier.verify(&[dead]);
    assert!(!result.passed, "edited statute served from the cache");
}

/// Item 3: the redundancy check returned the cached constitutional verdict.
#[test]
fn cache_keeps_the_checks_apart() {
    let s = grant("s", "x")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let uncached = StatuteVerifier::new().verify(std::slice::from_ref(&s));
    let cached = StatuteVerifier::new()
        .with_caching()
        .verify(std::slice::from_ref(&s));
    assert!(
        !uncached.suggestions.is_empty(),
        "redundant age >= 18 must be suggested"
    );
    assert_eq!(uncached.suggestions, cached.suggestions);
}

/// Item 5: every statute complied with every principle.
#[test]
fn equality_principle_rejects_a_condition_on_a_protected_attribute() {
    let s = grant("s", "benefit").with_precondition(Condition::AttributeEquals {
        key: "gender".to_string(),
        value: "male".to_string(),
    });
    let verifier = StatuteVerifier::with_principles(vec![ConstitutionalPrinciple {
        id: "equality".to_string(),
        name: "Equal Protection".to_string(),
        description: "All persons are equal under the law".to_string(),
        check: PrincipleCheck::NoDiscrimination,
    }]);
    let result = verifier.verify(&[s]);
    assert!(
        result
            .errors
            .iter()
            .any(|e| matches!(e, VerificationError::ConstitutionalConflict { .. })),
        "{:?}",
        result.errors
    );
}

/// Item 5: a free-text principle was reported as complied with.
#[test]
fn custom_principle_is_not_reported_as_passed() {
    let s = grant("s", "benefit");
    let verifier = StatuteVerifier::with_principles(vec![ConstitutionalPrinciple {
        id: "dignity".to_string(),
        name: "Human dignity".to_string(),
        description: "Human dignity is inviolable".to_string(),
        check: PrincipleCheck::Custom {
            description: "dignity".to_string(),
        },
    }]);
    assert!(!verifier.verify(&[s]).passed);
}

/// Item 6: unconditional statutes were never compared.
#[test]
fn unconditional_grant_and_revoke_of_the_same_right_contradict() {
    let g = grant("g", "Permission");
    let r = Statute::new("r", "r", Effect::new(EffectType::Revoke, "Permission"))
        .with_effect_parameter_for_tests();
    let result = StatuteVerifier::with_principles(Vec::new()).verify(&[g, r]);
    assert!(
        result
            .errors
            .iter()
            .any(|e| matches!(e, VerificationError::LogicalContradiction { .. })),
        "{:?}",
        result.errors
    );
}

/// Item 6: Grant and Revoke of different rights do not contradict.
#[test]
fn grant_and_revoke_of_different_rights_do_not_contradict() {
    let adult = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    let g = grant("g", "Voting").with_precondition(adult.clone());
    let r =
        Statute::new("r", "r", Effect::new(EffectType::Revoke, "Driving")).with_precondition(adult);
    let result = StatuteVerifier::with_principles(Vec::new()).verify(&[g, r]);
    assert!(
        !result
            .errors
            .iter()
            .any(|e| matches!(e, VerificationError::LogicalContradiction { .. })),
        "{:?}",
        result.errors
    );
}

trait TestStatuteExt {
    fn with_effect_parameter_for_tests(self) -> Self;
}

impl TestStatuteExt for Statute {
    fn with_effect_parameter_for_tests(mut self) -> Self {
        self.effect.parameters.insert(
            "procedure".to_string(),
            "appeal to the tribunal".to_string(),
        );
        self
    }
}

/// A condition outside the decided fragment is reported as undecided, never
/// as a pass.
#[test]
fn undecided_statute_is_incomplete_not_passed() {
    use crate::checks::{CheckKind, Outcome, UncheckedKind};
    let s = grant("t", "x").with_precondition(Condition::Threshold {
        attributes: vec![("x".to_string(), 0.57)],
        operator: ComparisonOp::Equal,
        value: 57.0,
    });
    let verifier = StatuteVerifier::with_principles(Vec::new());
    let report = verifier.verify_report(std::slice::from_ref(&s));
    assert_eq!(report.outcome(), Outcome::Incomplete);
    assert!(
        report
            .unchecked
            .iter()
            .any(|u| u.check == CheckKind::DeadStatutes && u.kind == UncheckedKind::Undecided)
    );
    let legacy = verifier.verify(&[s]);
    assert!(!legacy.passed);
    assert!(legacy.errors.iter().all(crate::checks::is_unchecked));
}

/// Recursion over hostile condition trees is bounded: a 20,000-level
/// condition is verified on a 256 KiB stack.
#[test]
fn deeply_nested_condition_does_not_overflow_the_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut c = Condition::Custom {
                description: "statute:B".to_string(),
            };
            for _ in 0..20_000 {
                c = Condition::Not(Box::new(c));
            }
            let mut a = grant("A", "a");
            a.preconditions.push(c);
            let b = grant("B", "b").with_precondition(custom_ref("A"));
            let statutes = vec![a, b];
            let result = StatuteVerifier::new().verify(&statutes);
            let cycles = result
                .errors
                .iter()
                .filter(|e| matches!(e, VerificationError::CircularReference { .. }))
                .count();
            let undecided = result.errors.iter().any(crate::checks::is_unchecked);
            for s in statutes {
                for p in s.preconditions {
                    p.drop_deep();
                }
            }
            (cycles, undecided, result.passed)
        });
    let outcome = handle
        .map_err(|e| e.to_string())
        .and_then(|h| h.join().map_err(|_| "verify panicked".to_string()));
    assert_eq!(outcome, Ok((1, true, false)));
}

/// The default due-process rule: a revocation needs a procedure.
#[test]
fn default_principles_flag_a_revocation_without_procedure() {
    let r = Statute::new("r", "r", Effect::new(EffectType::Revoke, "Licence"));
    let result = StatuteVerifier::new().verify(std::slice::from_ref(&r));
    assert!(result.errors.iter().any(|e| matches!(
        e,
        VerificationError::ConstitutionalConflict { principle, .. } if principle == "Due Process"
    )));
    let ok = r.with_effect_parameter_for_tests();
    assert!(StatuteVerifier::new().verify(&[ok]).passed);
}

/// A registered predicate decides a custom principle.
#[test]
fn registered_predicate_decides_a_custom_principle() {
    use crate::checks::principles::PrincipleFinding;
    let principle = ConstitutionalPrinciple {
        id: "dignity".to_string(),
        name: "Human dignity".to_string(),
        description: "Human dignity is inviolable".to_string(),
        check: PrincipleCheck::Custom {
            description: "dignity".to_string(),
        },
    };
    let verifier = StatuteVerifier::with_principles(vec![principle]).with_principle_predicate(
        "dignity",
        |s: &Statute| {
            if s.effect.description.contains("degrading") {
                PrincipleFinding::Violates {
                    reasons: vec!["degrading treatment".to_string()],
                }
            } else {
                PrincipleFinding::Complies
            }
        },
    );
    assert!(verifier.verify(&[grant("ok", "benefit")]).passed);
    assert!(!verifier.verify(&[grant("bad", "degrading search")]).passed);
}

/// With caching the result equals the uncached one, run after run.
#[test]
fn cached_and_uncached_results_agree() {
    let statutes = vec![
        grant("g", "Voting").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        Statute::new("r", "r", Effect::new(EffectType::Revoke, "Voting"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21))
            .with_effect_parameter_for_tests(),
    ];
    let plain = StatuteVerifier::new().verify(&statutes);
    let cached = StatuteVerifier::new().with_caching();
    for _ in 0..3 {
        let r = cached.verify(&statutes);
        assert_eq!(r.passed, plain.passed);
        assert_eq!(r.errors.len(), plain.errors.len());
        assert_eq!(r.warnings, plain.warnings);
        assert_eq!(r.suggestions, plain.suggestions);
    }
    assert!(!plain.passed, "g and r contradict for age >= 21");
}

/// Item 5 (registry): custom checks and composites over them were passes.
#[test]
fn jurisdiction_rules_do_not_pass_custom_checks() {
    use crate::{
        CombinationMode, CompositePrinciple, JurisdictionalRuleSet, PrincipleDefinition,
        PrincipleRegistry,
    };
    let custom = PrincipleDefinition::new("dignity", "Dignity", "Human dignity").with_check(
        PrincipleCheck::Custom {
            description: "dignity".to_string(),
        },
    );
    let equality = PrincipleDefinition::new("equality", "Equality", "Equal treatment")
        .with_check(PrincipleCheck::NoDiscrimination);
    let mut any = CompositePrinciple::new("any", "Any of them");
    any.components = vec!["dignity".to_string(), "equality".to_string()];
    any.combination_mode = CombinationMode::Any;
    let mut all = CompositePrinciple::new("all", "All of them");
    all.components = vec!["dignity".to_string(), "equality".to_string()];
    all.combination_mode = CombinationMode::All;
    let mut registry = PrincipleRegistry::new();
    registry.add_jurisdiction(
        JurisdictionalRuleSet::new("XX", "Test")
            .with_principle(custom)
            .with_principle(equality)
            .with_composite(any)
            .with_composite(all),
    );
    let neutral = grant("n", "benefit");
    let result = registry.verify_for_jurisdiction(&neutral, "XX");
    assert!(!result.passed);
    // The custom check and the All composite are not checked; the Any
    // composite passes through equality.
    assert_eq!(
        result
            .errors
            .iter()
            .filter(|e| crate::checks::is_unchecked(e))
            .count(),
        2,
        "{:?}",
        result.errors
    );
    let biased = grant("b", "benefit").with_precondition(Condition::HasAttribute {
        key: "religion".to_string(),
    });
    let result = registry.verify_for_jurisdiction(&biased, "XX");
    // equality fails, so All fails; Any is undecided (dignity unknown).
    let conflicts: Vec<_> = result
        .errors
        .iter()
        .filter_map(|e| match e {
            VerificationError::ConstitutionalConflict { principle, .. } => Some(principle.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        conflicts,
        vec!["Equality".to_string(), "All of them".to_string()]
    );
}

/// Item 12: every public entry point that walks conditions works on a
/// 20,000-level condition on a 256 KiB stack.
#[test]
fn public_walkers_do_not_overflow_on_deep_conditions() {
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut c = Condition::And(
                Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
                Box::new(Condition::Custom {
                    description: "statute:other".to_string(),
                }),
            );
            for _ in 0..20_000 {
                c = Condition::Not(Box::new(c));
            }
            let mut s = grant("deep", "x");
            s.preconditions.push(c);
            let statutes = vec![s];
            let metrics = crate::analyze_complexity(&statutes[0]);
            let report = crate::complexity_report(&statutes);
            let coverage = analyze_coverage(&statutes);
            let quality = crate::analyze_quality(&statutes[0]);
            let refs = crate::validate_cross_references(&statutes);
            let similar = crate::semantic_similarity(&statutes[0], &statutes[0]);
            let patterns = crate::mine_patterns(&statutes);
            let path =
                crate::build_verification_path(&statutes[0], &crate::VerificationResult::pass());
            let dot = path.to_dot();
            let cached = StatuteVerifier::new().with_caching().verify(&statutes);
            let summary = (
                metrics.condition_depth,
                report.is_empty(),
                coverage.total_conditions,
                coverage.satisfiable_conditions,
                quality.overall_score.is_finite(),
                refs.len(),
                similar.0.is_finite(),
                patterns.len() < 100,
                dot.is_empty(),
                cached.passed,
            );
            for s in statutes {
                for p in s.preconditions {
                    p.drop_deep();
                }
            }
            summary
        });
    let outcome = handle
        .map_err(|e| e.to_string())
        .and_then(|h| h.join().map_err(|_| "a walker panicked".to_string()));
    let (
        depth,
        empty_report,
        total,
        satisfiable,
        quality_ok,
        refs,
        similar_ok,
        _,
        empty_dot,
        passed,
    ) = match outcome {
        Ok(v) => v,
        Err(e) => panic!("{e}"),
    };
    assert_eq!(depth, 20_002);
    assert!(!empty_report && quality_ok && similar_ok && !empty_dot);
    assert_eq!(
        (total, satisfiable),
        (1, 0),
        "a too-deep condition is undecided"
    );
    assert_eq!(refs, 1, "the reference to a missing statute is found");
    assert!(!passed);
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_verification_agrees_with_sequential() {
    let statutes = vec![
        grant("A", "a").with_precondition(custom_ref("B")),
        grant("B", "b").with_precondition(custom_ref("A")),
        grant("g", "Voting").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
        Statute::new("r", "r", Effect::new(EffectType::Revoke, "Voting"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21))
            .with_effect_parameter_for_tests(),
        grant("t", "x").with_precondition(Condition::Threshold {
            attributes: vec![("x".to_string(), 0.5)],
            operator: ComparisonOp::GreaterThan,
            value: 1.0,
        }),
    ];
    let verifier = StatuteVerifier::new().with_caching();
    let sequential = verifier.verify(&statutes);
    let parallel = verifier.verify_parallel(&statutes);
    assert_eq!(sequential.passed, parallel.passed);
    assert_eq!(
        format!("{:?}", sequential.errors),
        format!("{:?}", parallel.errors)
    );
    assert_eq!(sequential.warnings, parallel.warnings);
    assert_eq!(sequential.suggestions, parallel.suggestions);
    let seq_cov = analyze_coverage(&statutes);
    let par_cov = crate::analyze_coverage_parallel(&statutes);
    assert_eq!(seq_cov.total_conditions, par_cov.total_conditions);
    assert_eq!(
        seq_cov.satisfiable_conditions,
        par_cov.satisfiable_conditions
    );
}

/// Item 3 (incremental path): an edit that keeps the id, title and number
/// of preconditions is verified again, not served from the state.
#[test]
fn incremental_state_sees_edits_with_the_same_shape() {
    let verifier = StatuteVerifier::new();
    let mut state = crate::IncrementalState::new();
    let reachable =
        grant("s", "x").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    assert!(verifier.verify_incremental(&[reachable], &mut state).passed);
    let dead = grant("s", "x").with_precondition(Condition::And(
        Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 30)),
        Box::new(Condition::age(ComparisonOp::LessThan, 20)),
    ));
    let result = verifier.verify_incremental(&[dead], &mut state);
    assert!(!result.passed, "the edited statute is dead: {result:?}");
}
