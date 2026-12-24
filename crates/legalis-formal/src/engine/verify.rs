//! Re-verification: a certificate checked again from scratch against the
//! statutes the reader holds.

use legalis_core::Statute;
use legalis_core::formal::{
    Certificate, Evidence, FORMAL_VERSION, FormalError, Statement, StatuteRef, Trust, Verdict,
    lower,
};

use super::certificate::{CERTIFICATE_VERSION, CoreMinimality, EngineCertificate, proof_digest};
use super::error::Rejection;
use super::obligation::{case_statement, provisions};
use super::options::VerifyOptions;

/// The outcome of [`reverify`]: the certificate of `legalis_core::formal`
/// as it stands after the checks that could be run again here, and what
/// was checked.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Reverification {
    certificate: Certificate,
    checks: Vec<String>,
}

impl Reverification {
    /// The certificate as re-verified: its evidence is what was checked
    /// again here, never more than the stored certificate claimed.
    #[must_use]
    pub fn certificate(&self) -> &Certificate {
        &self.certificate
    }

    /// The trust label after re-verification.
    #[must_use]
    pub fn trust(&self) -> Trust {
        self.certificate.trust()
    }

    /// Whether the re-verified result counts as established.
    #[must_use]
    pub fn is_established(&self) -> bool {
        self.certificate.is_established()
    }

    /// What was checked, and what could not be, in words.
    #[must_use]
    pub fn checks(&self) -> &[String] {
        &self.checks
    }
}

/// The order of labels: a re-verified certificate never ranks above the
/// stored one.
fn rank(trust: &Trust) -> u8 {
    match trust {
        Trust::KernelChecked { .. } => 4,
        Trust::EvaluatorReplayed => 3,
        Trust::SolverReported => 2,
        Trust::ModuloAbstractions => 1,
        _ => 0,
    }
}

fn binding(e: FormalError) -> Rejection {
    Rejection::StatutesChanged {
        detail: e.to_string(),
    }
}

/// The statute `reference` names, among `statutes`.
fn find(statutes: &[Statute], reference: &StatuteRef) -> Result<Statute, Rejection> {
    for s in statutes {
        if s.id == reference.id() && StatuteRef::of(s).map_err(binding)? == *reference {
            return Ok(s.clone());
        }
    }
    Err(Rejection::StatutesChanged {
        detail: format!(
            "no statute {} with digest {} was given",
            reference.id(),
            reference.digest()
        ),
    })
}

/// The statement of the question a "no case" answers: the statement
/// itself, or for a claim about every case its negation about some case.
fn question(statement: &Statement) -> Option<Statement> {
    let verdict = if statement.settled_by_a_case(Verdict::Holds) {
        Verdict::Holds
    } else {
        Verdict::Refuted
    };
    case_statement(statement, verdict)
}

/// Checks `certificate` again from scratch against `statutes`.
///
/// What is checked, in order:
///
/// 1. the format version and the version of `legalis_core::formal`;
/// 2. that every statute it names is among `statutes` with the recorded
///    content digest (a changed statute is refused);
/// 3. that the formal reading of those statutes today has the recorded
///    digest (Legalis reads them as it did);
/// 4. for a case: that the evaluator, run on the stored case, shows the
///    statement;
/// 5. for a kernel proof: that the digest of the stored text is the
///    recorded one, that the statements of the instance and existential
///    theorems are what Legalis states today for this claim and case, that
///    the stored text and theorem table are exactly the proof Legalis
///    writes again for this claim and case with the recorded options (so
///    no stored lemma statement is taken on its word), and that the kernel
///    accepts the text again (with the feature `lean` and
///    [`VerifyOptions::kernel`]; without them the result is at most a
///    replayed case);
/// 6. for a solver's "no case": that the core is not empty, that every
///    member of the core is a provision of the question, and that the case
///    stored for each member shows every other member; then, with the
///    feature `smt` and [`VerifyOptions::solver`], the question is asked
///    again with the verifier's budgets: a confirmed case refutes the
///    certificate ([`Rejection::Contradicted`]) and no answer lowers it to
///    unknown. The abstractions and assumptions of the result are those
///    stored together with those found today (without the solver: every
///    one of the statutes), so leaving them out of a certificate gains
///    nothing. The label stays the solver's; it is never raised;
/// 7. for a replayed case stored with a proof: that the proof holds only
///    modulo abstractions or assumptions (a proof that holds modulo
///    nothing contradicts a label lower than kernel-checked and is
///    refused), checked again by the kernel when it is in use.
///
/// # Errors
///
/// A [`Rejection`] naming the first check that failed. A kernel that
/// gives no answer is not a rejection: the result is then at most a
/// replayed case, and [`Reverification::checks`] says so.
pub fn reverify(
    statutes: &[Statute],
    certificate: &EngineCertificate,
    options: &VerifyOptions,
) -> Result<Reverification, Rejection> {
    if certificate.version() != CERTIFICATE_VERSION {
        return Err(Rejection::Version {
            found: certificate.version(),
            supported: CERTIFICATE_VERSION,
        });
    }
    if certificate.formal_version() != FORMAL_VERSION {
        return Err(Rejection::Version {
            found: certificate.formal_version(),
            supported: FORMAL_VERSION,
        });
    }
    let core = certificate.core();
    let statement = core.statement();
    let verdict = core.verdict();
    core.check_binding(statutes).map_err(binding)?;
    let named: Vec<&StatuteRef> = statement.statutes();
    if named.len() != certificate.statutes().len()
        || named
            .iter()
            .zip(certificate.statutes())
            .any(|(a, b)| *a != b)
    {
        return Err(Rejection::Malformed {
            detail: "the statutes of the certificate are not those of its statement".to_string(),
        });
    }
    let local = certificate
        .statutes()
        .iter()
        .map(|r| find(statutes, r))
        .collect::<Result<Vec<_>, _>>()?;
    let mut checks = vec![format!(
        "the statutes {} are given with the recorded content digests",
        local
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    )];
    let spec = lower(&local)
        .map_err(|e| Rejection::SpecChanged {
            recorded: core.spec_digest().unwrap_or("").to_string(),
            today: format!("(no reading: {e})"),
        })?
        .into_spec();
    let today = spec
        .digests()
        .map_err(|e| Rejection::Malformed {
            detail: e.to_string(),
        })?
        .spec()
        .to_string();
    match core.spec_digest() {
        Some(recorded) if recorded == today => {
            checks.push("the formal reading of the statutes is the recorded one".to_string());
        }
        Some(recorded) => {
            return Err(Rejection::SpecChanged {
                recorded: recorded.to_string(),
                today,
            });
        }
        None => {
            return Err(Rejection::Malformed {
                detail: "no digest of the formal reading is recorded".to_string(),
            });
        }
    }

    let replay = |witness: &legalis_core::formal::CaseContext| -> Result<Certificate, Rejection> {
        let replayed = Certificate::new(
            statement.clone(),
            verdict,
            Evidence::Replayed {
                witness: witness.clone(),
            },
        )
        .with_spec_digest(today.clone());
        if replayed.check_witness(&local).map_err(binding)? {
            Ok(replayed)
        } else {
            Err(Rejection::WitnessFails {
                detail: "the evaluator, run on the stored case, does not show the statement"
                    .to_string(),
            })
        }
    };

    let fresh = match core.evidence() {
        Evidence::KernelChecked { checker, proof, .. } => {
            let record = certificate.kernel().ok_or_else(|| Rejection::Malformed {
                detail: "kernel evidence without a stored proof".to_string(),
            })?;
            let witness = certificate.witness().ok_or_else(|| Rejection::Malformed {
                detail: "kernel evidence without the case it was proved for".to_string(),
            })?;
            let claim = case_statement(statement, verdict).ok_or_else(|| Rejection::Malformed {
                detail: "a proof about a case cannot settle this verdict".to_string(),
            })?;
            if checker != record.checker() {
                return Err(Rejection::Malformed {
                    detail: "the evidence and the stored proof name different checkers".to_string(),
                });
            }
            let digest = proof_digest(record.text())?;
            if digest != record.digest() || digest != *proof {
                return Err(Rejection::ProofDigest {
                    detail: format!(
                        "the text has digest {digest}; recorded {} and {proof}",
                        record.digest()
                    ),
                });
            }
            checks.push("the digest of the stored proof text is the recorded one".to_string());
            let replayed = replay(witness)?;
            checks.push("the evaluator, run on the stored case, shows the statement".to_string());
            kernel_again(
                &spec,
                &claim,
                witness,
                record,
                certificate.limits(),
                options,
                &mut checks,
                &today,
                core,
            )?
            .unwrap_or(replayed)
        }
        Evidence::Replayed { witness } => {
            if certificate.witness().is_some_and(|w| w != witness) {
                return Err(Rejection::Malformed {
                    detail: "the evidence and the stored case differ".to_string(),
                });
            }
            let replayed = replay(witness)?;
            checks.push("the evaluator, run on the stored case, shows the statement".to_string());
            if let Some(record) = certificate.kernel() {
                replayed_proof(
                    &spec,
                    statement,
                    verdict,
                    witness,
                    record,
                    certificate.limits(),
                    options,
                    &mut checks,
                )?;
            }
            replayed
                .with_abstractions(core.abstractions().to_vec())
                .with_assumptions(core.assumptions().to_vec())
        }
        Evidence::SolverReported { .. } => {
            if certificate.kernel().is_some() || certificate.witness().is_some() {
                return Err(Rejection::Malformed {
                    detail: "a solver's report with a stored proof or case".to_string(),
                });
            }
            if statement.settled_by_a_case(verdict) || verdict == Verdict::Open {
                return Err(Rejection::Malformed {
                    detail: "a solver's report of no case for a verdict that a case would settle"
                        .to_string(),
                });
            }
            if certificate.core_members().is_empty() {
                return Err(Rejection::Malformed {
                    detail: "a solver's report of no case without the core it rests on".to_string(),
                });
            }
            solver_core(statement, certificate, &local, &mut checks)?;
            no_case_again(core, &spec, &local, options, &mut checks)?
        }
        _ => {
            checks.push("nothing was established; nothing to check again".to_string());
            core.clone()
        }
    };
    let fresh = if rank(&fresh.trust()) > rank(&core.trust()) {
        checks.push(
            "the stored label is lower than what was checked; the stored one stands".to_string(),
        );
        core.clone()
    } else {
        fresh
    };
    Ok(Reverification {
        certificate: fresh,
        checks,
    })
}

/// A solver's "no case" as re-verification leaves it: asked again with the
/// verifier's budgets when the solver is in use (a confirmed case refutes
/// the certificate; no answer lowers it to unknown), otherwise taken as
/// reported. Either way the abstractions and assumptions it depends on
/// are those of the stored certificate together with those found today,
/// so a certificate that leaves them out does not come back with a higher
/// label: over-approximating them can only lower it.
fn no_case_again(
    core: &Certificate,
    spec: &legalis_core::formal::FormalSpec,
    local: &[Statute],
    options: &VerifyOptions,
    checks: &mut Vec<String>,
) -> Result<Certificate, Rejection> {
    let mut abstractions = core.abstractions().to_vec();
    let mut assumptions = core.assumptions().to_vec();
    let add = |into: &mut Vec<String>, from: Vec<String>| {
        for x in from {
            if !into.contains(&x) {
                into.push(x);
            }
        }
    };
    let asked = if options.solver() {
        asked_again(core.statement(), local, options)?
    } else {
        None
    };
    match asked {
        Some(Again::NoCase {
            abstractions: a,
            assumptions: b,
        }) => {
            checks.push(
                "the solver, asked again with the verifier's budgets, reports no case; that is \
                 still the solver's report and is not raised"
                    .to_string(),
            );
            add(&mut abstractions, a);
            add(&mut assumptions, b);
        }
        Some(Again::Open(reason)) => {
            checks.push(format!(
                "the solver, asked again, reached no answer ({reason}); the result is unknown"
            ));
            return Ok(Certificate::new(
                core.statement().clone(),
                Verdict::Open,
                Evidence::Unknown { reason },
            ));
        }
        None => {
            checks.push(
                "that no case exists is taken on trust from the stored solver report: the \
                 solver was not asked again (feature smt off, or switched off); every \
                 abstraction and assumption of the statutes is counted"
                    .to_string(),
            );
            add(
                &mut abstractions,
                spec.abstractions()
                    .iter()
                    .map(|a| a.id().to_string())
                    .collect(),
            );
            let every: Vec<usize> = (0..spec.statutes().len()).collect();
            let of_statutes = spec
                .assumptions_of(&every)
                .unwrap_or_else(|_| spec.assumptions().to_vec());
            add(
                &mut assumptions,
                of_statutes.iter().map(|a| a.text().to_string()).collect(),
            );
        }
    }
    Ok(core
        .clone()
        .with_abstractions(abstractions)
        .with_assumptions(assumptions))
}

/// What the solver answers when asked again.
#[cfg_attr(not(feature = "smt"), allow(dead_code))]
enum Again {
    NoCase {
        abstractions: Vec<String>,
        assumptions: Vec<String>,
    },
    Open(String),
}

#[cfg(feature = "smt")]
fn asked_again(
    statement: &Statement,
    local: &[Statute],
    options: &VerifyOptions,
) -> Result<Option<Again>, Rejection> {
    use super::pipeline::Found;
    let asked = super::solver::ask_again(local, statement, options.limits()).map_err(|e| {
        Rejection::Malformed {
            detail: format!("the question cannot be asked again: {e}"),
        }
    })?;
    Ok(Some(match asked.found {
        Found::Case(case) => {
            return Err(Rejection::Contradicted {
                detail: case.describe().join("; "),
            });
        }
        Found::NoCase { certificate, .. } => Again::NoCase {
            abstractions: certificate.abstractions().to_vec(),
            assumptions: certificate.assumptions().to_vec(),
        },
        Found::Open { certificate } => Again::Open(match certificate.evidence() {
            Evidence::Unknown { reason } | Evidence::Unsupported { reason } => reason.clone(),
            _ => "no answer".to_string(),
        }),
    }))
}

#[cfg(not(feature = "smt"))]
#[allow(clippy::unnecessary_wraps)]
fn asked_again(
    _statement: &Statement,
    _local: &[Statute],
    _options: &VerifyOptions,
) -> Result<Option<Again>, Rejection> {
    Ok(None)
}

/// A replayed case stored with a proof. The pipeline stores a proof next to
/// a replayed case only when the kernel accepted it modulo abstractions or
/// assumptions (otherwise the label is kernel-checked), so a stored proof
/// that holds modulo nothing contradicts the label; with the kernel in use
/// the proof is checked again, and a proof that holds modulo nothing today
/// is refused as well: the stored label is lower than its own proof.
#[allow(clippy::too_many_arguments)]
fn replayed_proof(
    spec: &legalis_core::formal::FormalSpec,
    statement: &Statement,
    verdict: Verdict,
    witness: &legalis_core::formal::CaseContext,
    record: &super::certificate::KernelRecord,
    recorded: &super::certificate::LimitsRecord,
    options: &VerifyOptions,
    checks: &mut Vec<String>,
) -> Result<(), Rejection> {
    let lower_than_its_proof = || Rejection::Malformed {
        detail: "the label is a replayed case, but the stored proof holds modulo nothing: the \
                 label is lower than its own proof"
            .to_string(),
    };
    if record.modulo().is_empty() {
        return Err(lower_than_its_proof());
    }
    if !options.kernel() {
        checks.push(
            "a proof checked modulo abstractions is stored; the kernel was not re-run, and it \
             does not change the label"
                .to_string(),
        );
        return Ok(());
    }
    #[cfg(feature = "lean")]
    {
        let claim = case_statement(statement, verdict).ok_or_else(|| Rejection::Malformed {
            detail: "a proof about a case cannot settle this verdict".to_string(),
        })?;
        match super::kernel::recheck(spec, &claim, witness, record, recorded, options.limits())? {
            super::kernel::Recheck::Accepted(modulo) if modulo.is_empty() => {
                Err(lower_than_its_proof())
            }
            super::kernel::Recheck::Accepted(_) => {
                checks.push(
                    "the kernel accepts the stored proof again, modulo abstractions; it does not \
                     change the label"
                        .to_string(),
                );
                Ok(())
            }
            super::kernel::Recheck::Undecided(reason) => {
                checks.push(format!(
                    "the kernel gave no answer on the stored proof ({reason}); it does not \
                     change the label"
                ));
                Ok(())
            }
        }
    }
    #[cfg(not(feature = "lean"))]
    {
        let _ = (spec, statement, verdict, witness, recorded);
        checks.push("the kernel was not re-run (feature lean off)".to_string());
        Ok(())
    }
}

/// The members of a solver core, each replayed with its case.
fn solver_core(
    statement: &Statement,
    certificate: &EngineCertificate,
    local: &[Statute],
    checks: &mut Vec<String>,
) -> Result<(), Rejection> {
    let asked = question(statement)
        .and_then(|q| provisions(&q, local))
        .ok_or_else(|| Rejection::Malformed {
            detail: "the statement has no question a solver could answer".to_string(),
        })?;
    let members = certificate.core_members();
    for (i, member) in members.iter().enumerate() {
        if !asked.contains(member.provision()) {
            return Err(Rejection::Malformed {
                detail: format!(
                    "the core names '{}', which the question does not ask",
                    member.text()
                ),
            });
        }
        match (member.minimality(), member.needed_by()) {
            (CoreMinimality::Shown, Some(case)) => {
                let shown = members
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .all(|(_, other)| other.provision().shown_by(local, case));
                if !shown {
                    return Err(Rejection::CoreWitnessFails {
                        member: member.text().to_string(),
                    });
                }
                checks.push(format!(
                    "without '{}', the other members hold in its stored case (replayed)",
                    member.text()
                ));
            }
            (CoreMinimality::Shown, None) => {
                return Err(Rejection::Malformed {
                    detail: format!("'{}' is said to be needed without a case", member.text()),
                });
            }
            _ => checks.push(format!("'{}' was not shown to be needed", member.text())),
        }
    }
    Ok(())
}

/// The kernel check again. `Ok(None)` when it was not run or gave no
/// answer (the caller keeps the replayed case), the kernel certificate
/// when it accepted the proof.
#[allow(clippy::too_many_arguments)]
fn kernel_again(
    spec: &legalis_core::formal::FormalSpec,
    claim: &Statement,
    witness: &legalis_core::formal::CaseContext,
    record: &super::certificate::KernelRecord,
    recorded: &super::certificate::LimitsRecord,
    options: &VerifyOptions,
    checks: &mut Vec<String>,
    today: &str,
    core: &Certificate,
) -> Result<Option<Certificate>, Rejection> {
    if !options.kernel() {
        checks.push(
            "the kernel was not re-run (feature lean off, or switched off); the label is that of \
             the replayed case"
                .to_string(),
        );
        return Ok(None);
    }
    #[cfg(feature = "lean")]
    {
        match super::kernel::recheck(spec, claim, witness, record, recorded, options.limits())? {
            super::kernel::Recheck::Accepted(modulo) if modulo.is_empty() => {
                checks.push(format!(
                    "the {} {} kernel accepts the stored proof against the statements Legalis \
                     writes today",
                    super::certificate::KERNEL_CHECKER,
                    super::certificate::KERNEL_VERSION
                ));
                Ok(Some(
                    Certificate::new(
                        core.statement().clone(),
                        core.verdict(),
                        Evidence::KernelChecked {
                            checker: super::certificate::KERNEL_CHECKER.to_string(),
                            version: super::certificate::KERNEL_VERSION.to_string(),
                            proof: record.digest().to_string(),
                        },
                    )
                    .with_spec_digest(today.to_string()),
                ))
            }
            super::kernel::Recheck::Accepted(_) => {
                checks.push(
                    "the kernel accepts the proof only modulo abstractions; the label is that of \
                     the replayed case"
                        .to_string(),
                );
                Ok(None)
            }
            super::kernel::Recheck::Undecided(reason) => {
                checks.push(format!(
                    "the kernel gave no answer ({reason}); the label is that of the replayed case"
                ));
                Ok(None)
            }
        }
    }
    #[cfg(not(feature = "lean"))]
    {
        let _ = (spec, claim, witness, record, recorded, today, core);
        checks.push("the kernel was not re-run (feature lean off)".to_string());
        Ok(None)
    }
}
