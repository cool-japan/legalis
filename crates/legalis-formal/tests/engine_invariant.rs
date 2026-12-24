//! The invariant of the release, walked over every kind of result the
//! engine gives: only a kernel-checked or an evaluator-replayed result
//! answers yes to "established", in the report, in the certificate and
//! after re-verification.

#![cfg(all(feature = "smt", feature = "lean"))]

mod engine_common;

use std::collections::BTreeSet;

use engine_common::*;
use legalis_core::formal::Trust;
use legalis_formal::engine::{
    Engines, ObligationKind, ObligationResult, ProveOptions, VerifyOptions, prove, reverify,
};

fn label(trust: &Trust) -> &'static str {
    match trust {
        Trust::KernelChecked { .. } => "kernel-checked",
        Trust::EvaluatorReplayed => "evaluator-replayed",
        Trust::SolverReported => "solver-reported",
        Trust::ModuloAbstractions => "modulo-abstractions",
        Trust::Unknown => "unknown",
        Trust::Unsupported => "unsupported",
        _ => "other",
    }
}

fn check(
    result: &ObligationResult,
    statutes: &[legalis_core::Statute],
    seen: &mut BTreeSet<&'static str>,
) {
    let trust = result.trust();
    let allowed = matches!(
        trust,
        Trust::KernelChecked { .. } | Trust::EvaluatorReplayed
    );
    assert_eq!(result.is_established(), allowed, "{result:#?}");
    assert_eq!(result.certificate().core().is_established(), allowed);
    seen.insert(label(&trust));
    match reverify(statutes, result.certificate(), &VerifyOptions::new()) {
        Ok(again) => {
            let ok = matches!(
                again.trust(),
                Trust::KernelChecked { .. } | Trust::EvaluatorReplayed
            );
            assert_eq!(again.is_established(), ok, "{again:#?}");
            // Never more than it was.
            if !allowed {
                assert!(!again.is_established(), "{again:#?}");
            }
        }
        Err(rejection) => panic!("an honest certificate was refused: {rejection} {result:#?}"),
    }
}

#[test]
fn only_checked_results_are_established() {
    let all = [
        ObligationKind::CanApply,
        ObligationKind::CanFailToApply,
        ObligationKind::ElementNecessary,
        ObligationKind::ExceptionDefeats,
        ObligationKind::Conflict,
        ObligationKind::Dead,
    ];
    let mut seen = BTreeSet::new();
    let runs: Vec<(Vec<legalis_core::Statute>, ProveOptions)> = vec![
        (
            vec![benefit(), revocation(), dead()],
            ProveOptions::new().with_kinds(&all),
        ),
        (vec![weighted()], ProveOptions::new().with_kinds(&all)),
        (
            vec![benefit(), dead()],
            ProveOptions::new()
                .with_kinds(&all)
                .with_engines(Engines::available().with_kernel(false)),
        ),
        (
            vec![benefit(), dead()],
            ProveOptions::new()
                .with_kinds(&all)
                .with_engines(Engines::available().with_solver(false))
                .with_case_attributes([("age", "70"), ("resident", "yes"), ("income", "100")]),
        ),
        // A matter of judgment: "no case" only modulo the abstraction.
        (vec![discretionary()], ProveOptions::new().with_kinds(&all)),
    ];
    for (statutes, options) in &runs {
        let report = prove(statutes, options).unwrap();
        assert!(!report.results().is_empty());
        for result in report.results() {
            check(result, statutes, &mut seen);
        }
    }
    for expected in [
        "kernel-checked",
        "evaluator-replayed",
        "solver-reported",
        "modulo-abstractions",
        "unknown",
        "unsupported",
    ] {
        assert!(seen.contains(expected), "{expected} not seen in {seen:?}");
    }
}
