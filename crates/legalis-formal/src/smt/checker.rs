//! The questions: functions over statutes that return a finding and, where
//! `legalis_core::formal` has a statement for the question, a certificate.

use legalis_core::Statute;
use legalis_core::formal::smtlib::{FlatBuilder, FlatProblem, FlatTerm, baseline};
use legalis_core::formal::{
    Assignment, CaseContext, Certificate, Evidence, FormalSpec, Statement, StatuteRef, Verdict,
    eval, lower, to_context,
};

use super::answer::{
    AmendmentAnswer, Finding, Minimality, SmtAnswer, SmtError, UnknownReason, Witness,
};
use super::core::{Subject, minimise};
use super::engine::SmtEngine;
use super::requirement::{Requirement, applies};
use super::solve::{Ground, Solved, solve};

/// The name of the solver in certificates.
pub const SOLVER: &str = "oxiz-solver";

/// The version of the solver this crate is built against.
pub const SOLVER_VERSION: &str = "0.3.4";

/// What a question found, before it is put into an answer.
struct Asked {
    finding: Finding,
    requirements: Vec<Requirement>,
    problem: FlatProblem,
    slices: Vec<legalis_core::formal::smtlib::SliceReport>,
    solves: usize,
}

/// Asks questions about a fixed list of statutes. They are lowered once,
/// together, so that every question about two of them compares the same
/// facts.
///
/// ```
/// use legalis_formal::smt::{Finding, SmtChecker, SmtEngine};
/// use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
///
/// let statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "aid"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
///     .with_precondition(Condition::income(ComparisonOp::LessThan, 10))
///     .with_precondition(Condition::age(ComparisonOp::LessThan, 16));
/// let checker = SmtChecker::new(&[statute], SmtEngine::default()).unwrap();
/// let dead = checker.dead(0).unwrap();
/// let core = dead.core().unwrap();
/// let names: Vec<&str> = core.members().iter().map(|m| m.name()).collect();
/// assert_eq!(names, ["statute s: precondition 0 is true", "statute s: precondition 2 is true"]);
/// assert!(core.is_minimal());
/// // The solver's word that no case exists is not a proof.
/// assert!(!dead.is_established());
/// ```
#[derive(Debug, Clone)]
pub struct SmtChecker {
    statutes: Vec<Statute>,
    spec: FormalSpec,
    baseline: Assignment,
    digest: String,
    engine: SmtEngine,
}

impl SmtChecker {
    /// Lowers `statutes` and keeps them for replay.
    ///
    /// # Errors
    ///
    /// [`SmtError::Formal`] when lowering fails.
    pub fn new(statutes: &[Statute], engine: SmtEngine) -> Result<Self, SmtError> {
        let spec = lower(statutes)?.into_spec();
        let baseline = baseline(&spec)?;
        let digest = spec.digests()?.spec().to_string();
        Ok(Self {
            statutes: statutes.to_vec(),
            spec,
            baseline,
            digest,
            engine,
        })
    }

    /// The specification the questions are asked about.
    #[must_use]
    pub fn spec(&self) -> &FormalSpec {
        &self.spec
    }

    /// The statutes.
    #[must_use]
    pub fn statutes(&self) -> &[Statute] {
        &self.statutes
    }

    /// The engine.
    #[must_use]
    pub fn engine(&self) -> &SmtEngine {
        &self.engine
    }

    fn statute(&self, index: usize) -> Result<&Statute, SmtError> {
        self.statutes
            .get(index)
            .ok_or(SmtError::NoStatute { index })
    }

    fn reference(&self, index: usize) -> Result<StatuteRef, SmtError> {
        Ok(StatuteRef::of(self.statute(index)?)?)
    }

    fn ground(&self) -> Ground<'_> {
        Ground {
            engine: &self.engine,
            spec: &self.spec,
            baseline: &self.baseline,
        }
    }

    fn replay_all(&self, requirements: &[Requirement], case: &CaseContext) -> Result<(), String> {
        for r in requirements {
            r.replay(&self.statutes, case)?;
        }
        Ok(())
    }

    /// Is there a case that meets every requirement? The general question
    /// every other one is made of.
    ///
    /// The requirements are cut into groups that share no fact; each group
    /// is one solver call. If any group has no solution, the solver's core
    /// of that group is minimised and returned. If every group has one, the
    /// solutions are put side by side and the whole case is replayed.
    ///
    /// # Errors
    ///
    /// [`SmtError`] when a requirement names a statute, precondition or
    /// exception that does not exist.
    pub fn ask(&self, requirements: &[Requirement]) -> Result<SmtAnswer, SmtError> {
        let asked = self.asked(requirements.to_vec())?;
        Ok(self.answer(asked, None))
    }

    fn check_requirement(&self, r: &Requirement) -> Result<(), SmtError> {
        for s in r.statutes() {
            let statute = self.statute(s)?;
            match r {
                Requirement::Precondition { index, .. }
                    if *index >= statute.preconditions.len() =>
                {
                    return Err(SmtError::NoPrecondition {
                        statute: s,
                        index: *index,
                    });
                }
                Requirement::Exception { index, .. } if *index >= statute.exceptions.len() => {
                    return Err(SmtError::NoException {
                        statute: s,
                        id: index.to_string(),
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn asked(&self, requirements: Vec<Requirement>) -> Result<Asked, SmtError> {
        for r in &requirements {
            self.check_requirement(r)?;
        }
        let mut builder = FlatBuilder::new(&self.spec);
        let mut of_member: Vec<Requirement> = Vec::new();
        for r in &requirements {
            let node = r.formula(&self.spec, &mut builder)?;
            if builder.term(node) == Some(&FlatTerm::True) {
                // True in every case; still replayed with the whole case.
                continue;
            }
            builder.member(r.describe(&self.statutes), node)?;
            of_member.push(r.clone());
        }
        let problem = builder.finish()?;
        let parts = problem.split()?;
        let slices = parts.iter().map(FlatProblem::slice).collect();
        let ground = self.ground();
        let mut solves = 0;
        let mut unknown: Option<UnknownReason> = None;
        let mut found: Vec<(&FlatProblem, Assignment, usize)> = Vec::new();
        for part in &parts {
            let reqs: Vec<Requirement> = part
                .members()
                .iter()
                .filter_map(|m| of_member.get(m.origin()).cloned())
                .collect();
            let all: Vec<usize> = (0..part.members().len()).collect();
            let replay = |case: &CaseContext| self.replay_all(&reqs, case);
            let (answer, n) = solve(&ground, part, &all, &replay);
            solves += n;
            match answer {
                Solved::Unsat(raw) => {
                    let subject = Subject {
                        ground: self.ground(),
                        statutes: &self.statutes,
                        problem: part,
                        requirements: &reqs,
                    };
                    let core = minimise(&subject, &all, raw.as_deref());
                    solves += core.solves();
                    return Ok(Asked {
                        finding: Finding::NoCase(core),
                        requirements,
                        problem,
                        slices,
                        solves,
                    });
                }
                Solved::Unknown(reason) => {
                    unknown.get_or_insert(reason);
                }
                Solved::Sat(accepted) => {
                    found.push((part, accepted.assignment, accepted.defaulted))
                }
            }
        }
        if let Some(reason) = unknown {
            return Ok(Asked {
                finding: Finding::Unknown(reason),
                requirements,
                problem,
                slices,
                solves,
            });
        }
        // Every group has a confirmed case; together they are one case.
        let mut assignment = self.baseline.clone();
        let mut defaulted = 0;
        for (part, values, open) in &found {
            defaulted += open;
            for d in part.declarations() {
                if let Some(v) = values.get(d.fact()) {
                    assignment.set(d.fact(), v);
                }
            }
        }
        let merged = self.confirm(&requirements, assignment, defaulted);
        let finding = match merged {
            Ok(witness) => Finding::Case(witness),
            Err(reason) if parts.len() > 1 => {
                // The groups' cases do not fit together as one case: ask
                // the whole problem at once.
                let all: Vec<usize> = (0..problem.members().len()).collect();
                let replay = |case: &CaseContext| self.replay_all(&requirements, case);
                let (answer, n) = solve(&ground, &problem, &all, &replay);
                solves += n;
                match answer {
                    Solved::Sat(a) => {
                        Finding::Case(Witness::new(a.case, a.assignment, a.defaulted))
                    }
                    Solved::Unknown(r) => Finding::Unknown(r),
                    // Each group alone has a case, so the whole has one;
                    // a solver that says otherwise is not believed.
                    Solved::Unsat(_) => Finding::Unknown(reason),
                }
            }
            Err(reason) => Finding::Unknown(reason),
        };
        Ok(Asked {
            finding,
            requirements,
            problem,
            slices,
            solves,
        })
    }

    /// The assumptions an answer depends on: those about the facts the
    /// problem declares, and those of the statutes the requirements name,
    /// also when their question folded to a constant and declares no fact
    /// of the attribute (`FormalSpec::assumptions_of`). When the statutes
    /// cannot be sliced, every assumption of the specification: more than
    /// needed, never fewer.
    fn assumptions(&self, requirements: &[Requirement], problem: &FlatProblem) -> Vec<String> {
        let mut statutes: Vec<usize> = requirements
            .iter()
            .flat_map(Requirement::statutes)
            .collect();
        statutes.sort_unstable();
        statutes.dedup();
        let of_statutes = self
            .spec
            .assumptions_of(&statutes)
            .unwrap_or_else(|_| self.spec.assumptions().to_vec());
        let mut out = problem.assumptions();
        for a in of_statutes {
            if !out.iter().any(|t| t == a.text()) {
                out.push(a.text().to_string());
            }
        }
        out
    }

    /// Checks a merged assignment as a single model is checked.
    fn confirm(
        &self,
        requirements: &[Requirement],
        assignment: Assignment,
        defaulted: usize,
    ) -> Result<Witness, UnknownReason> {
        let evaluation =
            eval(&self.spec, &assignment).map_err(|e| UnknownReason::ModelRejected {
                detail: e.to_string(),
            })?;
        if !evaluation.domain_holds() {
            return Err(UnknownReason::ModelRejected {
                detail: "the merged case violates a domain formula".to_string(),
            });
        }
        let case =
            to_context(&self.spec, &assignment).map_err(|e| UnknownReason::Unrealizable {
                detail: e.to_string(),
            })?;
        self.replay_all(requirements, &case)
            .map_err(|detail| UnknownReason::ReplayFailed { detail })?;
        Ok(Witness::new(case, assignment, defaulted))
    }

    /// Puts a finding into an answer; with a statement, also into a
    /// certificate. `on_case` and `on_no_case` are the verdicts a case and
    /// "no case" give the statement.
    fn answer(&self, asked: Asked, statement: Option<(Statement, Verdict, Verdict)>) -> SmtAnswer {
        let Asked {
            mut finding,
            requirements,
            problem,
            slices,
            solves,
        } = asked;
        let abstractions = problem.abstractions().to_vec();
        let assumptions = self.assumptions(&requirements, &problem);
        let certificate = statement.and_then(|(statement, on_case, on_no_case)| {
            match &finding {
                Finding::Case(w) => {
                    match Certificate::from_replay(
                        statement.clone(),
                        on_case,
                        &self.statutes,
                        w.case().clone(),
                    ) {
                        Ok(c) if c.verdict() == on_case => Some(c),
                        Ok(c) => {
                            // The statement's own replay disagrees with the
                            // requirements: not believed.
                            finding = Finding::Unknown(UnknownReason::ReplayFailed {
                                detail: "the replay of the statement does not confirm the case"
                                    .to_string(),
                            });
                            Some(c)
                        }
                        Err(e) => {
                            finding = Finding::Unknown(UnknownReason::Encoding {
                                detail: e.to_string(),
                            });
                            None
                        }
                    }
                }
                Finding::NoCase(core) => {
                    let witnesses = core
                        .members()
                        .iter()
                        .filter_map(|m| match m.minimality() {
                            Minimality::Shown(w) => Some(w.case().clone()),
                            _ => None,
                        })
                        .collect();
                    Some(
                        Certificate::new(
                            statement,
                            on_no_case,
                            Evidence::SolverReported {
                                solver: SOLVER.to_string(),
                                version: SOLVER_VERSION.to_string(),
                                core: core
                                    .members()
                                    .iter()
                                    .map(|m| m.name().to_string())
                                    .collect(),
                                witnesses,
                            },
                        )
                        .with_abstractions(abstractions.clone())
                        .with_assumptions(assumptions.clone())
                        .with_spec_digest(self.digest.clone()),
                    )
                }
                Finding::Unknown(reason) => Some(Certificate::new(
                    statement,
                    Verdict::Open,
                    Evidence::Unknown {
                        reason: reason.to_string(),
                    },
                )),
                Finding::Unsupported(reason) => Some(Certificate::new(
                    statement,
                    Verdict::Open,
                    Evidence::Unsupported {
                        reason: reason.clone(),
                    },
                )),
            }
        });
        SmtAnswer::new(
            finding,
            certificate,
            requirements,
            slices,
            abstractions,
            assumptions,
            solves,
        )
    }

    fn certified(
        &self,
        requirements: Vec<Requirement>,
        statement: Statement,
        on_case: Verdict,
        on_no_case: Verdict,
    ) -> Result<SmtAnswer, SmtError> {
        let asked = self.asked(requirements)?;
        Ok(self.answer(asked, Some((statement, on_case, on_no_case))))
    }

    /// Can the statute apply? A case is a replayed witness
    /// ([`Statement::CanApply`] holds); "no case" is the solver's word
    /// (refuted, solver-reported, with a minimised core).
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for an index out of range.
    pub fn can_apply(&self, statute: usize) -> Result<SmtAnswer, SmtError> {
        let reqs = applies(self.statute(statute)?, statute);
        let statement = Statement::CanApply {
            statute: self.reference(statute)?,
        };
        self.certified(reqs, statement, Verdict::Holds, Verdict::Refuted)
    }

    /// Is the statute dead (does it apply in no case)? "No case" holds the
    /// statement as the solver's word, with the core naming the
    /// provisions that cannot all hold; a case refutes it.
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for an index out of range.
    pub fn dead(&self, statute: usize) -> Result<SmtAnswer, SmtError> {
        let reqs = applies(self.statute(statute)?, statute);
        let statement = Statement::Dead {
            statute: self.reference(statute)?,
        };
        self.certified(reqs, statement, Verdict::Refuted, Verdict::Holds)
    }

    /// Can the statute definitely fail to apply?
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for an index out of range.
    pub fn can_fail_to_apply(&self, statute: usize) -> Result<SmtAnswer, SmtError> {
        self.statute(statute)?;
        let statement = Statement::CanFailToApply {
            statute: self.reference(statute)?,
        };
        self.certified(
            vec![Requirement::DoesNotApply { statute }],
            statement,
            Verdict::Holds,
            Verdict::Refuted,
        )
    }

    /// Is the precondition needed: is there a case in which it is false
    /// while the statute would apply without it?
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] or [`SmtError::NoPrecondition`].
    pub fn element_necessary(
        &self,
        statute: usize,
        precondition: usize,
    ) -> Result<SmtAnswer, SmtError> {
        let s = self.statute(statute)?;
        if precondition >= s.preconditions.len() {
            return Err(SmtError::NoPrecondition {
                statute,
                index: precondition,
            });
        }
        let reqs = applies(s, statute)
            .into_iter()
            .map(|r| match r {
                Requirement::Precondition { index, .. } if index == precondition => {
                    Requirement::Precondition {
                        statute,
                        index,
                        value: false,
                    }
                }
                other => other,
            })
            .collect();
        let statement = Statement::ElementNecessary {
            statute: self.reference(statute)?,
            precondition: u32::try_from(precondition).unwrap_or(u32::MAX),
        };
        self.certified(reqs, statement, Verdict::Holds, Verdict::Refuted)
    }

    /// Does the exception defeat the rule: is there a case in which the
    /// statute is in force, every precondition is true and the exception's
    /// condition is true?
    ///
    /// The exception is named by its id, as in
    /// [`Statement::ExceptionDefeats`], which a case of *any* exception
    /// with that id shows. When several exceptions share the id, each is
    /// asked in turn and the first replayed case is the answer; when none
    /// has one, no single core covers them all, so the answer is
    /// [`Finding::Unsupported`] with the reason (or the first
    /// [`Finding::Unknown`]), never the solver's "no case" about one of
    /// them.
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] or [`SmtError::NoException`].
    pub fn exception_defeats(
        &self,
        statute: usize,
        exception: &str,
    ) -> Result<SmtAnswer, SmtError> {
        let s = self.statute(statute)?;
        let indices: Vec<usize> = s
            .exceptions
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id == exception)
            .map(|(i, _)| i)
            .collect();
        if indices.is_empty() {
            return Err(SmtError::NoException {
                statute,
                id: exception.to_string(),
            });
        }
        let statement = Statement::ExceptionDefeats {
            statute: self.reference(statute)?,
            exception: exception.to_string(),
        };
        let requirements = |index: usize| {
            let mut reqs = vec![Requirement::InForce { statute }];
            reqs.extend(
                (0..s.preconditions.len()).map(|i| Requirement::Precondition {
                    statute,
                    index: i,
                    value: true,
                }),
            );
            reqs.push(Requirement::Exception {
                statute,
                index,
                value: true,
            });
            reqs
        };
        let certify = Some((statement, Verdict::Holds, Verdict::Refuted));
        if let [index] = indices.as_slice() {
            let asked = self.asked(requirements(*index))?;
            return Ok(self.answer(asked, certify));
        }
        let mut solves = 0usize;
        let mut unknown: Option<Asked> = None;
        for index in &indices {
            let mut asked = self.asked(requirements(*index))?;
            solves = solves.saturating_add(asked.solves);
            match asked.finding {
                Finding::Case(_) => {
                    asked.solves = solves;
                    return Ok(self.answer(asked, certify));
                }
                Finding::Unknown(_) if unknown.is_none() => unknown = Some(asked),
                _ => {}
            }
        }
        let mut asked = match unknown {
            Some(asked) => asked,
            None => Asked {
                finding: Finding::Unsupported(format!(
                    "{} exceptions share the id {exception:?}; the solver reports no case for \
                     each of them, but no single core covers them all",
                    indices.len()
                )),
                requirements: Vec::new(),
                problem: FlatBuilder::new(&self.spec).finish()?,
                slices: Vec::new(),
                solves: 0,
            },
        };
        asked.solves = solves;
        Ok(self.answer(asked, certify))
    }

    /// Do the two statutes apply together in some case? There is no
    /// statement for an overlap of statutes whose effects are not opposite,
    /// so the answer carries no certificate; see [`SmtChecker::conflict`].
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for an index out of range.
    pub fn overlap(&self, first: usize, second: usize) -> Result<SmtAnswer, SmtError> {
        let mut reqs = applies(self.statute(first)?, first);
        reqs.extend(applies(self.statute(second)?, second));
        let asked = self.asked(reqs)?;
        Ok(self.answer(asked, None))
    }

    /// Do two statutes with opposite effects
    /// ([`legalis_core::formal::EffectSpec::opposes`]) apply together in
    /// some case? Statutes whose effects are not opposite get
    /// [`Finding::Unsupported`].
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for an index out of range.
    pub fn conflict(&self, first: usize, second: usize) -> Result<SmtAnswer, SmtError> {
        let statement = Statement::OppositeEffectsOverlap {
            first: self.reference(first)?,
            second: self.reference(second)?,
        };
        let (a, b) = (
            self.spec.statutes().get(first),
            self.spec.statutes().get(second),
        );
        let opposes = matches!((a, b), (Some(a), Some(b)) if a.effect().opposes(b.effect()));
        if !opposes {
            let reason = "the effects of the two statutes are not opposite".to_string();
            let asked = Asked {
                finding: Finding::Unsupported(reason),
                requirements: Vec::new(),
                problem: FlatBuilder::new(&self.spec).finish()?,
                slices: Vec::new(),
                solves: 0,
            };
            return Ok(self.answer(asked, Some((statement, Verdict::Holds, Verdict::Refuted))));
        }
        let mut reqs = applies(self.statute(first)?, first);
        reqs.extend(applies(self.statute(second)?, second));
        self.certified(reqs, statement, Verdict::Holds, Verdict::Refuted)
    }

    /// Do the two formulations get the same answer in every case? A case
    /// in which they differ refutes it, replayed; "no such case" holds it
    /// as the solver's word.
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for an index out of range.
    pub fn equivalent(&self, first: usize, second: usize) -> Result<SmtAnswer, SmtError> {
        self.statute(first)?;
        self.statute(second)?;
        let statement = Statement::Equivalent {
            first: self.reference(first)?,
            second: self.reference(second)?,
        };
        self.certified(
            vec![Requirement::Differs { first, second }],
            statement,
            Verdict::Refuted,
            Verdict::Holds,
        )
    }

    /// Does the amendment change the outcome, and in which direction? Three
    /// questions: some case gets different answers; some case is covered
    /// only by the new version (widened); some only by the old one
    /// (narrowed). Each case found is replayed and certifies
    /// [`Statement::AmendmentDiffers`]; a "no case" for a direction has no
    /// statement and no certificate.
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for an index out of range.
    pub fn amendment(&self, before: usize, after: usize) -> Result<AmendmentAnswer, SmtError> {
        let statement = Statement::AmendmentDiffers {
            before: self.reference(before)?,
            after: self.reference(after)?,
        };
        let differs = self.certified(
            vec![Requirement::Differs {
                first: before,
                second: after,
            }],
            statement.clone(),
            Verdict::Holds,
            Verdict::Refuted,
        )?;
        let direction = |into: usize, from: usize| -> Result<SmtAnswer, SmtError> {
            let mut reqs = applies(self.statute(into)?, into);
            reqs.push(Requirement::NotApplies { statute: from });
            let asked = self.asked(reqs)?;
            let with_statement = matches!(asked.finding, Finding::Case(_));
            Ok(self.answer(
                asked,
                with_statement.then(|| (statement.clone(), Verdict::Holds, Verdict::Refuted)),
            ))
        };
        Ok(AmendmentAnswer::new(
            differs,
            direction(after, before)?,
            direction(before, after)?,
        ))
    }

    /// Is there a case in which all the statutes apply together? If not,
    /// the core names the provisions that cannot all hold. No statement of
    /// `legalis_core::formal` covers several statutes at once, so the
    /// answer carries no certificate.
    ///
    /// # Errors
    ///
    /// [`SmtError::NoStatute`] for an index out of range.
    pub fn jointly_satisfiable(&self, statutes: &[usize]) -> Result<SmtAnswer, SmtError> {
        let mut reqs = Vec::new();
        for s in statutes {
            reqs.extend(applies(self.statute(*s)?, *s));
        }
        let asked = self.asked(reqs)?;
        Ok(self.answer(asked, None))
    }
}
