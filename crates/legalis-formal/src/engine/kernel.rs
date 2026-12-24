//! The kernel stage (feature `lean`): the Lean statement and proof term
//! for a replayed case, checked by the OxiLean kernel; and the same check
//! again, from scratch, for a stored proof.

use legalis_core::formal::lean::{LeanModule, LeanOptions, ProfileLimits, emit};
use legalis_core::formal::proof::{Claim, ProofOptions, Prover, Role};
use legalis_core::formal::{Assignment, CaseContext, FormalSpec, Statement, from_context};

use super::certificate::{
    KERNEL_CHECKER, KernelRecord, LimitsRecord, TheoremRecord, TheoremRole, proof_digest,
};
use super::error::Rejection;
use super::options::EngineLimits;
use super::result::KernelAttempt;
use crate::lean::{CheckOptions, CheckReport, Expected, Verdict, check};

fn options(limits: &EngineLimits) -> CheckOptions {
    CheckOptions::new()
        .with_timeout(limits.kernel_timeout())
        .with_kernel_deadline(limits.kernel_deadline())
        .with_fuel(limits.kernel_fuel())
        .with_limits(limits.profile())
}

fn module(spec: &FormalSpec, limits: &EngineLimits) -> Result<LeanModule, String> {
    emit(spec, &LeanOptions::new().with_limits(limits.profile())).map_err(|e| e.to_string())
}

/// What the checker is told to expect: the statements that carry the
/// claim come from the claim (derived from the statutes and the case),
/// those of lemmas from the proof. A proof with no theorem in the role of
/// the claim claims nothing and is refused.
fn expected(
    module: &LeanModule,
    claim: &Claim,
    case: &Assignment,
    theorems: &[TheoremRecord],
) -> Result<Expected, Rejection> {
    let instances = theorems
        .iter()
        .filter(|t| t.role() == TheoremRole::Instance)
        .count();
    let existentials = theorems
        .iter()
        .filter(|t| t.role() == TheoremRole::Existential)
        .count();
    if instances != 1 || existentials > 1 {
        return Err(Rejection::Malformed {
            detail: format!(
                "a proof of a claim about some case has exactly one instance theorem and at most \
                 one existential one; this one has {instances} and {existentials}"
            ),
        });
    }
    let mut out = Expected::from_module(module);
    for t in theorems {
        let statement = match t.role() {
            TheoremRole::Instance => {
                claim
                    .instance_statement(case)
                    .map_err(|e| Rejection::WitnessFails {
                        detail: e.to_string(),
                    })?
            }
            TheoremRole::Existential => claim.closed_statement().to_string(),
            _ => t.statement().to_string(),
        };
        if statement != t.statement() {
            return Err(Rejection::StatementChanged {
                theorem: t.name().to_string(),
            });
        }
        out = out.with_theorem(t.name(), &statement);
    }
    Ok(out)
}

/// Whether every theorem is proved under the acceptance rule, with no
/// problem in the file and no `sorryAx` anywhere.
fn accepted(report: &CheckReport, module: &LeanModule, theorems: &[TheoremRecord]) -> bool {
    report.all_proved()
        && report.problems().is_empty()
        && theorems.iter().all(|t| {
            let name = format!("{}.{}", module.namespace(), t.name());
            report.is_proved(&name)
                && report
                    .outcome(&name)
                    .is_some_and(|o| !o.axioms().iter().any(|a| a == "sorryAx"))
        })
}

/// Why the report is not an acceptance: "undecided" when any declaration
/// got no answer, else the refusals.
fn refusal(report: &CheckReport) -> (bool, String) {
    let undecided = report
        .outcomes()
        .iter()
        .any(|o| matches!(o.verdict(), Verdict::Unknown(_)));
    let mut reasons: Vec<String> = report
        .outcomes()
        .iter()
        .filter(|o| !o.is_proved())
        .map(|o| format!("{}: {:?}", o.name(), o.verdict()))
        .collect();
    reasons.extend(report.problems().iter().map(|p| format!("{p:?}")));
    if reasons.is_empty() {
        reasons.push("not every expected declaration was proved".to_string());
    }
    (undecided, reasons.join("; "))
}

/// The theorem table of a script, as stored in a certificate.
fn records(
    script: &legalis_core::formal::proof::ProofScript,
) -> Result<Vec<TheoremRecord>, String> {
    let mut theorems = Vec::with_capacity(script.len());
    for t in script.theorems() {
        let role = match t.role() {
            Role::Lemma => TheoremRole::Lemma,
            Role::Instance => TheoremRole::Instance,
            Role::Existential => TheoremRole::Existential,
            other => return Err(format!("a theorem of role {other:?} is not recorded")),
        };
        theorems.push(TheoremRecord::new(
            t.name().to_string(),
            role,
            t.statement().to_string(),
        ));
    }
    Ok(theorems)
}

fn wide(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// The options the proof was written with, as the certificate records
/// them (the builders clamp each to its ceiling).
fn generation(recorded: &LimitsRecord) -> ProofOptions {
    ProofOptions::new()
        .with_limits(
            ProfileLimits::default()
                .with_operators(wide(recorded.profile_operators()))
                .with_nesting(wide(recorded.profile_nesting()))
                .with_source_bytes(wide(recorded.profile_source_bytes())),
        )
        .with_existential_binders(wide(recorded.existential_binders()))
}

/// The Lean statement and proof term that `case` shows `statement` (a
/// statement about some case), checked by the kernel.
pub(crate) fn certify(
    spec: &FormalSpec,
    statement: &Statement,
    case: &CaseContext,
    limits: &EngineLimits,
) -> (KernelAttempt, Option<KernelRecord>) {
    let not = |reason: String| (KernelAttempt::NotAttempted { reason }, None);
    let module = match module(spec, limits) {
        Ok(m) => m,
        Err(e) => {
            return not(format!(
                "the statutes cannot be written in the Lean Core profile: {e}"
            ));
        }
    };
    let prover = match Prover::new(spec, &module) {
        Ok(p) => p,
        Err(e) => return not(format!("no prover for the module: {e}")),
    };
    let claim = match prover.claim(statement) {
        Ok(c) => c,
        Err(e) => return not(format!("the claim cannot be stated: {e}")),
    };
    let assignment = match from_context(spec, case) {
        Ok(a) => a,
        Err(e) => return not(format!("the case cannot be read into facts: {e}")),
    };
    let proof_options = ProofOptions::new()
        .with_limits(limits.profile())
        .with_existential_binders(limits.existential_binders());
    let script = match prover.prove(&claim, &assignment, &proof_options) {
        Ok(s) => s,
        Err(e) => return not(format!("no proof term was written: {e}")),
    };
    let theorems = match records(&script) {
        Ok(t) => t,
        Err(reason) => return not(reason),
    };
    let text = script.text();
    let digest = match proof_digest(&text) {
        Ok(d) => d,
        Err(e) => return not(e.to_string()),
    };
    let expected = match expected(&module, &claim, &assignment, &theorems) {
        Ok(x) => x,
        Err(e) => return not(e.to_string()),
    };
    let report = match check(&module.with_theorems(&text), &expected, &options(limits)) {
        Ok(r) => r,
        Err(e) => {
            return (
                KernelAttempt::NotProved {
                    reason: e.to_string(),
                },
                None,
            );
        }
    };
    if accepted(&report, &module, &theorems) {
        let modulo = claim.modulo();
        let record = KernelRecord::new(theorems, text, digest, modulo.clone());
        return (
            KernelAttempt::Checked {
                checker: record.checker().to_string(),
                version: record.version().to_string(),
                modulo,
            },
            Some(record),
        );
    }
    let (undecided, reason) = refusal(&report);
    if undecided {
        (KernelAttempt::Undecided { reason }, None)
    } else {
        (KernelAttempt::NotProved { reason }, None)
    }
}

/// The answer of the kernel when a stored proof is checked again.
pub(crate) enum Recheck {
    /// Accepted; holds modulo these.
    Accepted(Vec<String>),
    /// No answer.
    Undecided(String),
}

/// Checks a stored proof again from scratch: the module is emitted again
/// from `spec`, the claim derived again from `statement`, the case read
/// again from the stored witness, and the proof written again with the
/// recorded options; the stored text and theorem table must be exactly
/// that proof (nothing of a stored proof is taken on its word, its lemma
/// statements included), and the kernel checks it against the statements
/// derived today.
pub(crate) fn recheck(
    spec: &FormalSpec,
    statement: &Statement,
    case: &CaseContext,
    record: &KernelRecord,
    recorded: &LimitsRecord,
    limits: &EngineLimits,
) -> Result<Recheck, Rejection> {
    let fails = |detail: String| Rejection::ProofFails { detail };
    if record.checker() != KERNEL_CHECKER {
        return Err(Rejection::Malformed {
            detail: format!(
                "the proof was checked by {}, not by {KERNEL_CHECKER}",
                record.checker()
            ),
        });
    }
    if record.profile_version() != legalis_core::formal::lean::LEAN_PROFILE_VERSION {
        return Err(Rejection::Malformed {
            detail: format!(
                "the proof is written in version {} of the Lean Core profile",
                record.profile_version()
            ),
        });
    }
    let module = module(spec, limits).map_err(fails)?;
    let prover = Prover::new(spec, &module).map_err(|e| fails(e.to_string()))?;
    let claim = prover.claim(statement).map_err(|e| fails(e.to_string()))?;
    let assignment = from_context(spec, case).map_err(|e| Rejection::WitnessFails {
        detail: e.to_string(),
    })?;
    let expected = expected(&module, &claim, &assignment, record.theorems())?;
    let script = prover
        .prove(&claim, &assignment, &generation(recorded))
        .map_err(|e| {
            fails(format!(
                "Legalis writes no proof for this claim and case: {e}"
            ))
        })?;
    let written = records(&script).map_err(fails)?;
    if script.text() != record.text() || written != record.theorems() {
        return Err(fails(
            "the stored proof is not the proof Legalis writes for this claim and case".to_string(),
        ));
    }
    let report = check(
        &module.with_theorems(record.text()),
        &expected,
        &options(limits),
    )
    .map_err(|e| fails(e.to_string()))?;
    if accepted(&report, &module, record.theorems()) {
        return Ok(Recheck::Accepted(claim.modulo()));
    }
    match refusal(&report) {
        (true, reason) => Ok(Recheck::Undecided(reason)),
        (false, reason) => Err(fails(reason)),
    }
}
