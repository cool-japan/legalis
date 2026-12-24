//! The pipeline: for each obligation, a case (supplied, or found by the
//! solver), its replay through the evaluator, the Lean statement and
//! proof term, the kernel check, the label.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use legalis_core::Statute;
use legalis_core::formal::{
    CaseContext, Certificate, Evidence, FormalSpec, StatuteRef, Verdict, from_context, lower,
    to_context,
};

use super::certificate::{
    CoreRecord, EngineCertificate, KERNEL_CHECKER, KERNEL_VERSION, KernelRecord, LimitsRecord,
    Parts, WitnessSource,
};
use super::error::{EngineError, Feature};
use super::obligation::{Obligation, case_statement, plan};
use super::options::{ProveOptions, SuppliedCase};
use super::result::{AbstractionNote, KernelAttempt, ObligationResult, Report, StatuteSummary};

/// What the solver found for one obligation.
#[cfg_attr(not(feature = "smt"), allow(dead_code))]
pub(crate) enum Found {
    /// A case, already replayed through the evaluator by the checker.
    Case(CaseContext),
    /// "No case", the solver's word, with its core.
    NoCase {
        certificate: Certificate,
        core: Vec<CoreRecord>,
        confirmed: bool,
    },
    /// Unknown or unsupported, with its certificate.
    Open { certificate: Certificate },
}

/// The solver's answer to one obligation.
#[cfg_attr(not(feature = "smt"), allow(dead_code))]
pub(crate) struct Asked {
    pub(crate) found: Found,
    pub(crate) abstractions: Vec<String>,
    pub(crate) notes: Vec<String>,
}

/// The statutes of one obligation, lowered together and only they.
struct Subject {
    local: Vec<Statute>,
    refs: Vec<StatuteRef>,
    spec: FormalSpec,
    digest: String,
    #[cfg(feature = "smt")]
    checker: Option<crate::smt::SmtChecker>,
}

impl Subject {
    fn new(
        statutes: &[Statute],
        indices: &[usize],
        #[cfg(feature = "smt")] engine: Option<&crate::smt::SmtEngine>,
    ) -> Result<Self, EngineError> {
        let mut local = Vec::with_capacity(indices.len());
        for i in indices {
            local.push(
                statutes
                    .get(*i)
                    .ok_or(EngineError::NoStatute { index: *i })?
                    .clone(),
            );
        }
        let refs = local
            .iter()
            .map(StatuteRef::of)
            .collect::<Result<Vec<_>, _>>()?;
        let spec = lower(&local)?.into_spec();
        let digest = spec.digests()?.spec().to_string();
        #[cfg(feature = "smt")]
        let checker = match engine {
            Some(engine) => Some(crate::smt::SmtChecker::new(&local, engine.clone()).map_err(
                |e| EngineError::Solver {
                    detail: e.to_string(),
                },
            )?),
            None => None,
        };
        Ok(Self {
            local,
            refs,
            spec,
            digest,
            #[cfg(feature = "smt")]
            checker,
        })
    }
}

/// The supplied case read into the facts of `spec` and turned back into
/// a case of its own (the form a certificate stores).
fn carry(spec: &FormalSpec, supplied: &SuppliedCase) -> Result<CaseContext, String> {
    let assignment = supplied
        .read(|context| from_context(spec, context))
        .map_err(|e| e.to_string())?;
    to_context(spec, &assignment).map_err(|e| e.to_string())
}

/// A note when the confirmed `case` is not one the attributes of a single
/// entity can present. The formal reading treats every answer of the
/// evaluation context as independent (`get_age` does not look at an
/// attribute `age`, a formula does not look at the attributes it names);
/// an `AttributeBasedContext` ties them together. The case stays what it
/// is - a case of the evaluation context, confirmed by the evaluator - and
/// its label does not change; the note says that it is not a case of one
/// person's attributes.
fn presentation_note(
    statement: &legalis_core::formal::Statement,
    local: &[Statute],
    case: &CaseContext,
) -> Option<String> {
    const WHY: &str = "it is a case of the evaluation context, whose answers the formal reading \
                       treats as independent of one another";
    let attributes = match case.as_attributes() {
        Ok(a) => a,
        Err(clash) => {
            return Some(format!(
                "this example case cannot be presented as the attributes of one entity \
                 (AttributeBasedContext): {clash}; {WHY}"
            ));
        }
    };
    let entity = legalis_core::AttributeBasedContext::new(attributes.into_iter().collect());
    match statement.shown_in(local, &entity) {
        Ok(true) => None,
        Ok(false) => Some(format!(
            "this example case does not show the finding when presented as the attributes of \
             one entity (AttributeBasedContext): there an attribute or formula named like an \
             answer of the case (for example `age` or `income`) is read from the same \
             attributes; {WHY}"
        )),
        Err(e) => Some(format!(
            "whether this example case can be presented as the attributes of one entity was \
             not checked: {e}"
        )),
    }
}

fn check_engines(options: &ProveOptions) -> Result<(), EngineError> {
    let engines = options.engines();
    if engines.solver() && !cfg!(feature = "smt") {
        return Err(EngineError::MissingFeature {
            feature: Feature::Smt,
        });
    }
    if engines.kernel() && !cfg!(feature = "lean") {
        return Err(EngineError::MissingFeature {
            feature: Feature::Lean,
        });
    }
    if !engines.solver() && !engines.kernel() {
        return Err(EngineError::NoEngine {
            missing: vec![Feature::Smt, Feature::Lean],
        });
    }
    if !engines.solver() && options.cases().is_empty() {
        return Err(EngineError::NothingToCertify {
            missing: Feature::Smt,
        });
    }
    if !engines.solver() && !options.certify_cases() {
        // Only replaying supplied cases needs no engine at all; that is
        // `legalis_core::formal::Certificate::from_replay`, not this.
        return Err(EngineError::NoEngine {
            missing: vec![Feature::Smt],
        });
    }
    Ok(())
}

fn summaries(statutes: &[Statute]) -> Result<Vec<StatuteSummary>, EngineError> {
    let mut out = Vec::with_capacity(statutes.len());
    for (index, statute) in statutes.iter().enumerate() {
        let lowered = lower(std::slice::from_ref(statute))?;
        let spec = lowered.spec();
        let abstractions = spec
            .abstractions()
            .iter()
            .map(|a| {
                AbstractionNote::new(
                    a.id().to_string(),
                    a.construct().to_string(),
                    a.reason().to_string(),
                )
            })
            .collect();
        let assumptions = spec
            .assumptions()
            .iter()
            .map(|a| a.text().to_string())
            .collect();
        out.push(StatuteSummary::new(
            index,
            statute,
            abstractions,
            assumptions,
        ));
    }
    Ok(out)
}

/// Proves what can be proved about `statutes`: one result per obligation,
/// each with its certificate and trust label. See [`crate::engine`] for
/// the pipeline and the label of every path.
///
/// # Errors
///
/// [`EngineError::NoStatutes`] for an empty list (checked first);
/// [`EngineError::NoEngine`], [`EngineError::MissingFeature`] or
/// [`EngineError::NothingToCertify`] when the engines in use can do
/// nothing;
/// [`EngineError::NoStatute`] for an amendment or equivalence naming a
/// position outside the list; [`EngineError::Formal`] when a statute
/// cannot be read formally; [`EngineError::Solver`] when the solver
/// cannot be set up.
pub fn prove(statutes: &[Statute], options: &ProveOptions) -> Result<Report, EngineError> {
    // An empty list is the caller's error whatever the engines; it is
    // reported first, in every build.
    if statutes.is_empty() {
        return Err(EngineError::NoStatutes);
    }
    check_engines(options)?;
    let engines = options.engines();
    let whole = lower(statutes)?.into_spec();
    let opposed = |a: usize, b: usize| match (whole.statutes().get(a), whole.statutes().get(b)) {
        (Some(x), Some(y)) => x.effect().opposes(y.effect()),
        _ => false,
    };
    let obligations = plan(
        statutes,
        options.kinds(),
        &opposed,
        options.amendments(),
        options.equivalences(),
    )?;
    #[cfg(feature = "smt")]
    let engine = engines
        .solver()
        .then(|| super::solver::engine(options.limits()));
    let mut subjects: BTreeMap<Vec<usize>, Subject> = BTreeMap::new();
    let mut results = Vec::with_capacity(obligations.len());
    for obligation in obligations {
        let subject = match subjects.entry(obligation.statutes()) {
            Entry::Occupied(o) => o.into_mut(),
            Entry::Vacant(v) => {
                let subject = Subject::new(
                    statutes,
                    v.key(),
                    #[cfg(feature = "smt")]
                    engine.as_ref(),
                )?;
                v.insert(subject)
            }
        };
        results.push(run(&obligation, subject, options)?);
    }
    Ok(Report::new(
        summaries(statutes)?,
        results,
        engines.solver(),
        engines.kernel(),
    ))
}

/// One obligation through the pipeline.
fn run(
    obligation: &Obligation,
    subject: &Subject,
    options: &ProveOptions,
) -> Result<ObligationResult, EngineError> {
    let engines = options.engines();
    let statement = obligation.statement(&subject.local)?;
    let (on_case, _) = obligation.verdicts();
    let mut notes = Vec::new();

    // 1. The supplied cases, in order: the first the evaluator confirms.
    let mut found: Option<(CaseContext, WitnessSource)> = None;
    for (k, supplied) in options.cases().iter().enumerate() {
        match carry(&subject.spec, supplied) {
            Ok(case) => {
                let replayed = Certificate::from_replay(
                    statement.clone(),
                    on_case,
                    &subject.local,
                    case.clone(),
                )?;
                if replayed.is_established() {
                    found = Some((case, WitnessSource::Supplied(k)));
                    break;
                }
                notes.push(format!(
                    "supplied case {} does not show this when the evaluator is run on it",
                    k + 1
                ));
            }
            Err(e) => notes.push(format!(
                "supplied case {} cannot be carried into a case of its own: {e}",
                k + 1
            )),
        }
    }

    // 2. The solver, when no supplied case shows it.
    let asked = if found.is_none() && engines.solver() {
        ask_solver(subject, obligation, &statement)?
    } else {
        None
    };
    if found.is_none() && !engines.solver() {
        notes.push(
            "no supplied case shows this; finding a case, or reporting that none exists, \
             needs the solver (feature smt), which is not in use"
                .to_string(),
        );
    }
    if let Some(answer) = &asked {
        notes.extend(answer.notes.iter().cloned());
        if let Found::Case(case) = &answer.found {
            found = Some((case.clone(), WitnessSource::Solver));
        }
    }
    let limits = LimitsRecord::of(options.limits(), engines.solver(), engines.kernel());

    // 3. A case: replay it, then the kernel.
    if let Some((case, source)) = found {
        let replayed =
            Certificate::from_replay(statement.clone(), on_case, &subject.local, case.clone())?
                .with_spec_digest(subject.digest.clone());
        if !replayed.is_established() {
            // The checker replays every case it reports; a disagreement
            // here is reported as what it is.
            notes.push("the evaluator does not confirm the case".to_string());
            let certificate = EngineCertificate::new(Parts {
                statutes: subject.refs.clone(),
                certificate: replayed,
                witness: Some(case),
                source: Some(source),
                kernel: None,
                core: Vec::new(),
                core_confirmed: false,
                limits,
            });
            let attempt = KernelAttempt::NotAttempted {
                reason: "the case does not replay".to_string(),
            };
            return Ok(ObligationResult::new(
                obligation.clone(),
                certificate,
                attempt,
                Vec::new(),
                notes,
            ));
        }
        if let Some(note) = presentation_note(&statement, &subject.local, &case) {
            notes.push(note);
        }
        let (attempt, record) = kernel_stage(subject, &statement, on_case, &case, options);
        let core = match &record {
            Some(r) if r.modulo().is_empty() => Certificate::new(
                statement.clone(),
                on_case,
                Evidence::KernelChecked {
                    checker: KERNEL_CHECKER.to_string(),
                    version: KERNEL_VERSION.to_string(),
                    proof: r.digest().to_string(),
                },
            )
            .with_spec_digest(subject.digest.clone()),
            _ => replayed,
        };
        let certificate = EngineCertificate::new(Parts {
            statutes: subject.refs.clone(),
            certificate: core,
            witness: Some(case),
            source: Some(source),
            kernel: record,
            core: Vec::new(),
            core_confirmed: false,
            limits,
        });
        return Ok(ObligationResult::new(
            obligation.clone(),
            certificate,
            attempt,
            Vec::new(),
            notes,
        ));
    }

    // 4. No case: the solver's word, or nothing.
    let no_kernel = |reason: &str| KernelAttempt::NotAttempted {
        reason: reason.to_string(),
    };
    let (core_certificate, core, confirmed, abstractions, attempt) = match asked {
        Some(Asked {
            found:
                Found::NoCase {
                    certificate,
                    core,
                    confirmed,
                },
            abstractions,
            ..
        }) => (
            certificate,
            core,
            confirmed,
            abstractions,
            no_kernel("no case exists by the solver's report; a kernel checks cases, not reports"),
        ),
        Some(Asked {
            found: Found::Open { certificate },
            abstractions,
            ..
        }) => (
            certificate,
            Vec::new(),
            false,
            abstractions,
            no_kernel("the solver reached no answer"),
        ),
        _ => (
            Certificate::new(
                statement.clone(),
                Verdict::Open,
                Evidence::Unsupported {
                    reason:
                        "no supplied case shows this, and the solver (feature smt) is not in use"
                            .to_string(),
                },
            )
            .with_spec_digest(subject.digest.clone()),
            Vec::new(),
            false,
            Vec::new(),
            no_kernel("no case"),
        ),
    };
    let core_certificate = if core_certificate.spec_digest().is_none() {
        core_certificate.with_spec_digest(subject.digest.clone())
    } else {
        core_certificate
    };
    let certificate = EngineCertificate::new(Parts {
        statutes: subject.refs.clone(),
        certificate: core_certificate,
        witness: None,
        source: None,
        kernel: None,
        core,
        core_confirmed: confirmed,
        limits,
    });
    Ok(ObligationResult::new(
        obligation.clone(),
        certificate,
        attempt,
        abstractions,
        notes,
    ))
}

/// The solver's answer, when the solver is built and set up.
#[cfg(feature = "smt")]
fn ask_solver(
    subject: &Subject,
    obligation: &Obligation,
    statement: &legalis_core::formal::Statement,
) -> Result<Option<Asked>, EngineError> {
    match subject.checker.as_ref() {
        Some(checker) => {
            super::solver::ask(checker, obligation, statement, &subject.local).map(Some)
        }
        None => Ok(None),
    }
}

/// Without the feature `smt` there is no solver to ask.
#[cfg(not(feature = "smt"))]
#[allow(clippy::unnecessary_wraps)]
fn ask_solver(
    _subject: &Subject,
    _obligation: &Obligation,
    _statement: &legalis_core::formal::Statement,
) -> Result<Option<Asked>, EngineError> {
    Ok(None)
}

/// The kernel stage for a replayed case.
fn kernel_stage(
    subject: &Subject,
    statement: &legalis_core::formal::Statement,
    verdict: Verdict,
    case: &CaseContext,
    options: &ProveOptions,
) -> (KernelAttempt, Option<KernelRecord>) {
    if !options.engines().kernel() {
        return (
            KernelAttempt::NotAttempted {
                reason: "the kernel (feature lean) is not in use".to_string(),
            },
            None,
        );
    }
    if !options.certify_cases() {
        return (
            KernelAttempt::NotAttempted {
                reason: "sending cases to the kernel is switched off".to_string(),
            },
            None,
        );
    }
    let Some(claim) = case_statement(statement, verdict) else {
        return (
            KernelAttempt::NotAttempted {
                reason: "no case can settle this verdict".to_string(),
            },
            None,
        );
    };
    #[cfg(feature = "lean")]
    {
        super::kernel::certify(&subject.spec, &claim, case, options.limits())
    }
    #[cfg(not(feature = "lean"))]
    {
        let _ = (subject, claim, case);
        (
            KernelAttempt::NotAttempted {
                reason: "the kernel (feature lean) is not built".to_string(),
            },
            None,
        )
    }
}
