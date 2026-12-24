#![cfg(feature = "lean")]
//! Proof-carrying statutes on generated statutes and cases: a generated
//! script that the kernel accepts means the claim is true of the case, and
//! a case that does not show the claim never gets an accepted script.
//!
//! * When the evaluator says the case shows the claim, the script is
//!   written and the kernel proves every theorem of it.
//! * When it says the case does not, the generator refuses - and the
//!   script forced out of it for an almost-right case (one fact flipped, a
//!   number moved by one or put on a threshold, a value one step outside
//!   its range) is rejected by the kernel.
//! * A script written for a statute with one comparison swapped or one
//!   threshold moved passes for the statute as enacted only where the
//!   claim is true of it anyway.
//! * Small limits give split scripts that still check, or typed errors.
//!
//! The arbiter of "the case shows the claim" is the ordinary evaluator
//! (`Certificate::from_replay`), which knows nothing of the formal
//! reading; where a case cannot be handed to it, the generator's own
//! evaluation stands in.

mod proof_common;

use std::cell::Cell;
use std::collections::HashMap;

use legalis_core::formal::lean::{LeanOptions, ProfileLimits};
use legalis_core::formal::proof::{Claim, ProofError, ProofOptions, ProofScript, Prover};
use legalis_core::formal::{Assignment, FormalError, Statement, from_context};
use legalis_core::{AttributeBasedContext, Statute};
use proof_common::{
    Dice, World, accepted, attributes, check_script, miscompared, near_misses, statute,
    try_check_script, try_world,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestCaseError, TestRunner};

/// A runner for `cases` generated inputs; the environment variable
/// `LEGALIS_PROOF_CASES` asks for a longer run.
fn runner(cases: u32) -> TestRunner {
    let cases = std::env::var("LEGALIS_PROOF_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(cases);
    TestRunner::new(Config {
        cases,
        max_shrink_iters: 48,
        failure_persistence: None,
        ..Config::default()
    })
}

fn fail(text: impl Into<String>) -> TestCaseError {
    TestCaseError::fail(text.into())
}

/// The case of `attributes` in `w`, or `None` when the bridge refuses it
/// as outside the domain of the specification.
fn base_case(
    w: &World,
    attributes: &HashMap<String, String>,
) -> Result<Option<Assignment>, TestCaseError> {
    match from_context(&w.spec, &AttributeBasedContext::new(attributes.clone())) {
        Ok(case) => Ok(Some(case)),
        Err(FormalError::OutOfDomain { .. }) => Ok(None),
        Err(e) => Err(fail(e.to_string())),
    }
}

/// The claim of `statement`, or `None` when it cannot be made for a
/// reason that is not a defect: the effects are not opposite.
fn claim_of(
    w: &World,
    prover: &Prover<'_>,
    statement: &Statement,
    cases: &[Assignment],
) -> Result<Option<Claim>, TestCaseError> {
    match prover.claim(statement) {
        Ok(claim) => Ok(Some(claim)),
        Err(ProofError::EffectsNotOpposite { .. }) => {
            for case in cases {
                if w.evaluator_says(statement, case) == Some(true) {
                    return Err(fail(format!(
                        "{statement:?}: refused as not opposite, shown by the evaluator"
                    )));
                }
            }
            Ok(None)
        }
        Err(e) => Err(fail(format!("{statement:?}: {e}"))),
    }
}

#[derive(Default)]
struct Tally {
    worlds: Cell<usize>,
    /// Claims and cases the ordinary evaluator could be asked about.
    judged: Cell<usize>,
    proved: Cell<usize>,
    refused: Cell<usize>,
    forged_rejected: Cell<usize>,
    forged_true_anyway: Cell<usize>,
    split: Cell<usize>,
    too_large: Cell<usize>,
    no_literal: Cell<usize>,
}

fn bump(cell: &Cell<usize>) {
    cell.set(cell.get() + 1);
}

/// The honest route for one claim and one case: `Some(script)` when a
/// script was written and the kernel proved all of it.
fn honest(
    w: &World,
    prover: &Prover<'_>,
    statement: &Statement,
    claim: &Claim,
    case: &Assignment,
    limits: ProfileLimits,
    tally: &Tally,
) -> Result<Option<ProofScript>, TestCaseError> {
    let says = w.evaluator_says(statement, case);
    if says.is_some() {
        bump(&tally.judged);
    }
    match prover.prove(claim, case, &ProofOptions::new().with_limits(limits)) {
        Ok(script) => {
            if says == Some(false) {
                return Err(fail(format!(
                    "{statement:?}: a script was written for a case the evaluator rejects\n{}",
                    script.text()
                )));
            }
            let report = check_script(
                &w.module,
                claim,
                Some(case),
                &script,
                ProfileLimits::default(),
            );
            if !accepted(&report, &script) {
                return Err(fail(format!(
                    "{statement:?}: an honest script was not accepted\n{}\n{}\n{report:#?}",
                    w.module.text(),
                    script.text()
                )));
            }
            bump(&tally.proved);
            if script.is_split() {
                bump(&tally.split);
            }
            Ok(Some(script))
        }
        Err(ProofError::NotShown { detail }) => {
            if says == Some(true) {
                return Err(fail(format!(
                    "{statement:?}: the evaluator confirms the case, the generator refuses: {detail}"
                )));
            }
            bump(&tally.refused);
            Ok(None)
        }
        Err(ProofError::LimitExceeded { found, limit, .. }) => {
            if found <= limit {
                return Err(fail("a limit error within the limit"));
            }
            bump(&tally.too_large);
            Ok(None)
        }
        // A number one step below the least value of its fact has no
        // numeral: it is no case at all.
        Err(ProofError::Lean(_)) => {
            if says.is_some() {
                return Err(fail(format!(
                    "{statement:?}: no literal for a case the bridge accepts"
                )));
            }
            bump(&tally.no_literal);
            Ok(None)
        }
        Err(e) => Err(fail(format!("{statement:?}: {e}"))),
    }
}

#[test]
fn an_accepted_script_means_the_case_shows_the_claim() {
    let tally = Tally::default();
    let strategy = (
        statute("s-a"),
        proptest::option::weighted(0.6, statute("s-b")),
        attributes(),
        any::<u64>(),
    );
    let result = runner(72).run(&strategy, |(first, second, attributes, seed)| {
        let mut statutes: Vec<Statute> = vec![first];
        statutes.extend(second);
        // The emitter may refuse (a construct outside the profile, a
        // definition past its limits): then there is nothing to prove.
        let Some(w) = try_world(statutes, &LeanOptions::new()) else {
            return Ok(());
        };
        let prover = Prover::new(&w.spec, &w.module).map_err(|e| {
            fail(format!(
                "the prover refuses an emitted module: {e}\n{}",
                w.module.text()
            ))
        })?;
        let Some(base) = base_case(&w, &attributes)? else {
            return Ok(());
        };
        bump(&tally.worlds);
        let mut dice = Dice(seed | 1);
        let mut cases = vec![base.clone()];
        cases.extend(near_misses(&w.spec, &base, &mut dice, 3));
        let limits = [
            ProfileLimits::default(),
            ProfileLimits::default(),
            ProfileLimits::default().with_operators(48).with_nesting(12),
            ProfileLimits::default().with_operators(20).with_nesting(6),
        ][dice.roll(4)];

        let mut statements = w.statements();
        while statements.len() > 3 {
            statements.swap_remove(dice.roll(statements.len()));
        }
        for statement in &statements {
            let Some(claim) = claim_of(&w, &prover, statement, &cases)? else {
                continue;
            };
            let mut shown: Vec<Option<ProofScript>> = Vec::new();
            for case in &cases {
                shown.push(honest(
                    &w, &prover, statement, &claim, case, limits, &tally,
                )?);
            }
            // The script of a case that shows the claim, restated for a
            // case next to it: accepted only if that case shows it too.
            for (a, script) in shown.iter().enumerate() {
                if script.is_none() {
                    continue;
                }
                for (b, other) in cases.iter().enumerate() {
                    if a == b || *other == cases[a] {
                        continue;
                    }
                    let options = ProofOptions::new().with_limits(limits);
                    let forged = match prover.prove_unchecked(&claim, other, &cases[a], &options) {
                        Ok(forged) => forged,
                        Err(ProofError::Lean(_) | ProofError::LimitExceeded { .. }) => continue,
                        Err(e) => return Err(fail(format!("{statement:?}: {e}"))),
                    };
                    let report = check_script(
                        &w.module,
                        &claim,
                        Some(other),
                        &forged,
                        ProfileLimits::default(),
                    );
                    if accepted(&report, &forged) {
                        let own = prover.prove(&claim, other, &options);
                        if w.evaluator_says(statement, other) == Some(false)
                            || matches!(own, Err(ProofError::NotShown { .. }))
                        {
                            return Err(fail(format!(
                                "{statement:?}: THE KERNEL ACCEPTED A SCRIPT FOR A CASE THAT DOES \
                                 NOT SHOW THE CLAIM\n{}\n{}",
                                w.module.text(),
                                forged.text()
                            )));
                        }
                        bump(&tally.forged_true_anyway);
                    } else {
                        bump(&tally.forged_rejected);
                    }
                }
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        panic!("{e}");
    }
    eprintln!(
        "worlds {}, judged by the evaluator {}, proved {}, refused {}, forged and rejected {}, \
         restated and true {}, split {}, too large {}, no literal {}",
        tally.worlds.get(),
        tally.judged.get(),
        tally.proved.get(),
        tally.refused.get(),
        tally.forged_rejected.get(),
        tally.forged_true_anyway.get(),
        tally.split.get(),
        tally.too_large.get(),
        tally.no_literal.get(),
    );
    // The run was not empty-handed.
    assert!(tally.worlds.get() >= 12, "{}", tally.worlds.get());
    assert!(tally.judged.get() >= 48, "{}", tally.judged.get());
    assert!(tally.proved.get() >= 12, "{}", tally.proved.get());
    assert!(tally.refused.get() >= 12, "{}", tally.refused.get());
    assert!(
        tally.forged_rejected.get() >= 4,
        "{}",
        tally.forged_rejected.get()
    );
}

#[test]
fn a_script_for_a_miscompared_statute_passes_only_where_the_claim_is_true() {
    let tally = Tally::default();
    let strategy = (statute("s-a"), attributes(), any::<u64>());
    let result = runner(72).run(&strategy, |(enacted, attributes, seed)| {
        let mut dice = Dice(seed | 1);
        let Some(changed) = miscompared(&enacted, &mut dice) else {
            return Ok(());
        };
        let (Some(right), Some(wrong)) = (
            try_world(vec![enacted], &LeanOptions::new()),
            try_world(vec![changed], &LeanOptions::new()),
        ) else {
            return Ok(());
        };
        // The same facts in the same order, or a case of one is no case of
        // the other.
        let names = |w: &World| -> Vec<(String, i128, i128)> {
            w.spec
                .schema()
                .facts()
                .iter()
                .map(|f| (f.name().to_string(), f.lower().get(), f.upper().get()))
                .collect()
        };
        if names(&right) != names(&wrong) {
            return Ok(());
        }
        let Some(base) = base_case(&right, &attributes)? else {
            return Ok(());
        };
        bump(&tally.worlds);
        let mut cases = vec![base.clone()];
        cases.extend(near_misses(&right.spec, &base, &mut dice, 3));
        let right_prover =
            Prover::new(&right.spec, &right.module).map_err(|e| fail(e.to_string()))?;
        let wrong_prover =
            Prover::new(&wrong.spec, &wrong.module).map_err(|e| fail(e.to_string()))?;
        let pairs: Vec<(Statement, Statement)> = right
            .statements()
            .into_iter()
            .zip(wrong.statements())
            .collect();
        for (statement, wrong_statement) in pairs.iter().take(4) {
            let (Ok(claim), Ok(wrong_claim)) = (
                right_prover.claim(statement),
                wrong_prover.claim(wrong_statement),
            ) else {
                return Err(fail("a claim about one statute is always made"));
            };
            for case in &cases {
                // Written for the changed statute, by the honest route.
                let Ok(script) = wrong_prover.prove(&wrong_claim, case, &ProofOptions::new())
                else {
                    continue;
                };
                // Checked against the statute as enacted. The instance
                // statement needs literals; a case outside the ranges has
                // none and got no script above.
                // A script that names a definition the enacted module
                // does not have is refused before any proof is looked at.
                let report = try_check_script(
                    &right.module,
                    &claim,
                    Some(case),
                    &script,
                    ProfileLimits::default(),
                );
                if report.is_ok_and(|report| accepted(&report, &script)) {
                    let own = right_prover.prove(&claim, case, &ProofOptions::new());
                    if right.evaluator_says(statement, case) == Some(false)
                        || matches!(own, Err(ProofError::NotShown { .. }))
                    {
                        return Err(fail(format!(
                            "{statement:?}: THE KERNEL ACCEPTED A SCRIPT WRITTEN FOR ANOTHER \
                             FORMULA\n{}\n{}",
                            right.module.text(),
                            script.text()
                        )));
                    }
                    bump(&tally.forged_true_anyway);
                } else {
                    // Rejected: then the two statutes really differ here,
                    // or the script leans on a definition that changed.
                    bump(&tally.forged_rejected);
                }
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        panic!("{e}");
    }
    eprintln!(
        "worlds {}, rejected for the enacted statute {}, true of both {}",
        tally.worlds.get(),
        tally.forged_rejected.get(),
        tally.forged_true_anyway.get(),
    );
    assert!(tally.worlds.get() >= 8, "{}", tally.worlds.get());
    assert!(
        tally.forged_rejected.get() >= 1,
        "{}",
        tally.forged_rejected.get()
    );
    assert!(
        tally.forged_true_anyway.get() >= 1,
        "{}",
        tally.forged_true_anyway.get()
    );
}
