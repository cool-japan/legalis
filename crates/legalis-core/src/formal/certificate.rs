//! Results about statutes, and how far each may be trusted.
//!
//! A [`Certificate`] says one thing about statutes ([`Statement`]), names
//! the statutes by content digest ([`StatuteRef`]), gives a [`Verdict`] and
//! the [`Evidence`] for it. From the evidence follows a [`Trust`] label,
//! and one function - [`Certificate::is_established`] - answers the
//! question "does this result count?". It says yes for exactly two labels:
//! a proof checked by a kernel, and a case replayed through the ordinary
//! evaluator. A solver's word, a result that depends on an abstraction or
//! an assumption, "unknown" and "unsupported" do not count.
//!
//! A certificate is data: anyone can write one, and
//! [`Certificate::is_established`] judges the label it carries, not
//! whether the label is deserved. What a reader can do without trusting
//! the author is in [`Certificate::check_witness`], which runs the
//! evaluator again on the statutes the reader holds; a kernel-checked
//! proof is checked again by the kernel named in the evidence. An engine
//! that has found a case should build its certificate with
//! [`Certificate::from_replay`], which replays first.
//!
//! ```
//! use legalis_core::formal::{
//!     from_context, lower, to_context, Certificate, Evidence, Statement, StatuteRef, Verdict,
//! };
//! use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
//! use std::collections::HashMap;
//!
//! let statute = Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
//! let lowered = lower(std::slice::from_ref(&statute)).unwrap();
//! let adult = AttributeBasedContext::new(HashMap::from([("age".to_string(), "30".to_string())]));
//! let case = to_context(lowered.spec(), &from_context(lowered.spec(), &adult).unwrap()).unwrap();
//!
//! let statement = Statement::CanApply { statute: StatuteRef::of(&statute).unwrap() };
//! let certificate = Certificate::new(statement.clone(), Verdict::Holds, Evidence::Replayed { witness: case });
//! assert!(certificate.is_established());
//! assert!(certificate.check_witness(&[statute]).unwrap());
//!
//! // A solver's "no case exists" is a report, not a proof.
//! let reported = Certificate::new(
//!     statement,
//!     Verdict::Refuted,
//!     Evidence::SolverReported { solver: "oxiz".into(), version: "0".into(), core: vec![], witnesses: vec![] },
//! );
//! assert!(!reported.is_established());
//! ```

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::bridge::CaseContext;
use super::error::FormalError;
use super::spec::FORMAL_VERSION;
use crate::applicability::{Applicability, NotApplicableReason, assess};
use crate::{EvaluationContext, Statute};

/// A statute named by its id and its content digest
/// ([`crate::digest::statute_digest`], hexadecimal), which covers every
/// field of the statute.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct StatuteRef {
    id: String,
    digest: String,
}

impl StatuteRef {
    /// The reference to `statute` as it is now.
    ///
    /// # Errors
    ///
    /// [`FormalError::Digest`] when the digest cannot be computed.
    pub fn of(statute: &Statute) -> Result<Self, FormalError> {
        Ok(Self {
            id: statute.id.clone(),
            digest: crate::digest::statute_digest(statute)?.to_hex(),
        })
    }

    /// The id of the statute.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The content digest of the statute.
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }

    fn find<'a>(&self, statutes: &'a [Statute]) -> Result<&'a Statute, FormalError> {
        for s in statutes {
            if s.id == self.id && crate::digest::statute_digest(s)?.to_hex() == self.digest {
                return Ok(s);
            }
        }
        Err(FormalError::Binding {
            detail: format!(
                "no statute {} with digest {} was given",
                self.id, self.digest
            ),
        })
    }
}

/// What a certificate says. Every statement is about the answers of
/// [`crate::applicability::assess`] over all cases (all evaluation
/// contexts).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Statement {
    /// In some case the statute applies.
    CanApply {
        /// The statute.
        statute: StatuteRef,
    },
    /// In some case the statute definitely does not apply.
    CanFailToApply {
        /// The statute.
        statute: StatuteRef,
    },
    /// The precondition is not redundant: in some case it is false while
    /// the statute would apply without it (the statute is in force, every
    /// other precondition is true and no exception applies).
    ElementNecessary {
        /// The statute.
        statute: StatuteRef,
        /// The position of the precondition.
        precondition: u32,
    },
    /// The exception defeats the rule: in some case the statute is in
    /// force, every precondition is true and the condition of this
    /// exception is true, so the statute does not apply.
    ExceptionDefeats {
        /// The statute.
        statute: StatuteRef,
        /// The id of the exception.
        exception: String,
    },
    /// Two statutes whose effects are opposite
    /// ([`crate::contradiction::effects_conflict`]) apply in one case.
    OppositeEffectsOverlap {
        /// One statute.
        first: StatuteRef,
        /// The other.
        second: StatuteRef,
    },
    /// The amendment changes the outcome: in some case the two versions
    /// get different answers (applies, does not apply, undetermined).
    AmendmentDiffers {
        /// The statute before.
        before: StatuteRef,
        /// The statute after.
        after: StatuteRef,
    },
    /// The two formulations get the same answer in every case.
    Equivalent {
        /// One formulation.
        first: StatuteRef,
        /// The other.
        second: StatuteRef,
    },
    /// The statute is dead: it applies in no case.
    Dead {
        /// The statute.
        statute: StatuteRef,
    },
}

/// The answer of a certificate to its statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Verdict {
    /// The statement is true.
    Holds,
    /// The statement is false.
    Refuted,
    /// Not decided.
    Open,
}

/// What a certificate offers in support of its verdict.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Evidence {
    /// A proof term was checked by a proof kernel.
    KernelChecked {
        /// The identity of the checker.
        checker: String,
        /// Its version.
        version: String,
        /// The digest of the checked proof.
        proof: String,
    },
    /// A case that shows the verdict when the ordinary evaluator is run on
    /// it.
    Replayed {
        /// The case.
        witness: CaseContext,
    },
    /// A solver reported the verdict.
    SolverReported {
        /// The identity of the solver.
        solver: String,
        /// Its version.
        version: String,
        /// The names of the constraints it reported as jointly
        /// unsatisfiable, when it reported that.
        core: Vec<String>,
        /// Cases it produced along the way.
        witnesses: Vec<CaseContext>,
    },
    /// No answer was reached.
    Unknown {
        /// Why (time limit, incomplete theory, failed replay, ...).
        reason: String,
    },
    /// The question is outside what the engine supports.
    Unsupported {
        /// Why.
        reason: String,
    },
}

/// How far a result may be trusted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub enum Trust {
    /// Checked by a proof kernel; what is trusted is that kernel.
    KernelChecked {
        /// The identity of the checker.
        checker: String,
        /// Its version.
        version: String,
    },
    /// A case confirmed by the ordinary evaluator; what is trusted is the
    /// evaluator, which is the meaning of the statutes anyway.
    EvaluatorReplayed,
    /// Reported by a solver; what is trusted is the whole solver.
    SolverReported,
    /// Holds only if the listed abstractions and assumptions are granted.
    ModuloAbstractions,
    /// Nothing is known.
    Unknown,
    /// The question was not supported.
    Unsupported,
}

/// A statement about statutes with its verdict, its evidence and
/// everything the verdict depends on.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Certificate {
    version: u32,
    statement: Statement,
    verdict: Verdict,
    evidence: Evidence,
    abstractions: Vec<String>,
    assumptions: Vec<String>,
    spec_digest: Option<String>,
}

/// What the evaluator answers for a statute, without the explanation.
fn answer<C: EvaluationContext + ?Sized>(statute: &Statute, case: &C) -> Option<bool> {
    match assess(statute, case) {
        Applicability::Applies => Some(true),
        Applicability::DoesNotApply(_) => Some(false),
        Applicability::Undetermined(_) => None,
    }
}

impl Statement {
    /// Whether a single case can settle this statement with this verdict:
    /// "in some case" statements are shown by a case, "in every case"
    /// statements are refuted by one.
    #[must_use]
    pub fn settled_by_a_case(&self, verdict: Verdict) -> bool {
        match self {
            Self::Equivalent { .. } | Self::Dead { .. } => verdict == Verdict::Refuted,
            _ => verdict == Verdict::Holds,
        }
    }

    /// The statutes the statement is about.
    #[must_use]
    pub fn statutes(&self) -> Vec<&StatuteRef> {
        match self {
            Self::CanApply { statute }
            | Self::CanFailToApply { statute }
            | Self::ElementNecessary { statute, .. }
            | Self::ExceptionDefeats { statute, .. }
            | Self::Dead { statute } => vec![statute],
            Self::OppositeEffectsOverlap { first, second } | Self::Equivalent { first, second } => {
                vec![first, second]
            }
            Self::AmendmentDiffers { before, after } => vec![before, after],
        }
    }

    /// Whether the evaluator, run on `context`, shows what a certificate
    /// with this statement and a verdict settled by a case
    /// ([`Statement::settled_by_a_case`]) says: the statute applies (for
    /// [`Statement::CanApply`] and [`Statement::Dead`]), definitely does not
    /// apply, the element alone stands in the way, an exception with the id
    /// defeats it, both opposed statutes apply, or the two statutes answer
    /// differently. The statutes are found among `statutes` by id and
    /// content digest.
    ///
    /// Any [`EvaluationContext`] can be asked, for example the
    /// `AttributeBasedContext` of one entity, to see whether a case found
    /// for the formal reading (a [`CaseContext`], whose answers are
    /// independent of one another) also exists as the attributes of one
    /// entity.
    ///
    /// ```
    /// use std::collections::HashMap;
    /// use legalis_core::formal::{Statement, StatuteRef};
    /// use legalis_core::{AttributeBasedContext, ComparisonOp, Condition, Effect, EffectType, Statute};
    ///
    /// let s = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"))
    ///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
    /// let statement = Statement::CanApply { statute: StatuteRef::of(&s).unwrap() };
    /// let person = AttributeBasedContext::new(HashMap::from([("age".to_string(), "70".to_string())]));
    /// assert!(statement.shown_in(&[s], &person).unwrap());
    /// ```
    ///
    /// # Errors
    ///
    /// [`FormalError::Binding`] when a statute it names is not among
    /// `statutes` with its digest.
    pub fn shown_in<C: EvaluationContext>(
        &self,
        statutes: &[Statute],
        context: &C,
    ) -> Result<bool, FormalError> {
        self.shown_by(statutes, context)
    }

    fn shown_by<C: EvaluationContext>(
        &self,
        statutes: &[Statute],
        case: &C,
    ) -> Result<bool, FormalError> {
        Ok(match self {
            Self::CanApply { statute } | Self::Dead { statute } => {
                answer(statute.find(statutes)?, case) == Some(true)
            }
            Self::CanFailToApply { statute } => {
                answer(statute.find(statutes)?, case) == Some(false)
            }
            Self::ElementNecessary {
                statute,
                precondition,
            } => {
                let s = statute.find(statutes)?;
                let index = *precondition as usize;
                match s.preconditions.get(index) {
                    Some(element) => {
                        let mut without = s.clone();
                        without.preconditions.remove(index);
                        element.evaluate(case) == Ok(false) && answer(&without, case) == Some(true)
                    }
                    None => false,
                }
            }
            Self::ExceptionDefeats { statute, exception } => {
                let s = statute.find(statutes)?;
                matches!(
                    assess(s, case),
                    Applicability::DoesNotApply(NotApplicableReason::ExceptionApplies { .. })
                ) && s
                    .exceptions
                    .iter()
                    .any(|e| e.id == *exception && e.condition.evaluate(case) == Ok(true))
            }
            Self::OppositeEffectsOverlap { first, second } => {
                let (a, b) = (first.find(statutes)?, second.find(statutes)?);
                crate::contradiction::effects_conflict(&a.effect, &b.effect)
                    && answer(a, case) == Some(true)
                    && answer(b, case) == Some(true)
            }
            Self::AmendmentDiffers {
                before: first,
                after: second,
            }
            | Self::Equivalent { first, second } => {
                answer(first.find(statutes)?, case) != answer(second.find(statutes)?, case)
            }
        })
    }
}

impl Certificate {
    /// A certificate that depends on no abstraction and no assumption.
    #[must_use]
    pub fn new(statement: Statement, verdict: Verdict, evidence: Evidence) -> Self {
        Self {
            version: FORMAL_VERSION,
            statement,
            verdict,
            evidence,
            abstractions: Vec::new(),
            assumptions: Vec::new(),
            spec_digest: None,
        }
    }

    /// The certificate for a case an engine offers in support of
    /// `verdict`. The ordinary evaluator is run on the case first, and it
    /// is the arbiter: only if it shows what is claimed does the
    /// certificate carry the verdict with the case as replayed evidence.
    /// Otherwise the verdict is [`Verdict::Open`] and the evidence is
    /// [`Evidence::Unknown`], naming the failed replay.
    ///
    /// # Errors
    ///
    /// [`FormalError::Binding`] when `statutes` are not the statutes the
    /// statement names.
    pub fn from_replay(
        statement: Statement,
        verdict: Verdict,
        statutes: &[Statute],
        witness: CaseContext,
    ) -> Result<Self, FormalError> {
        let offered = Self::new(statement, verdict, Evidence::Replayed { witness });
        if offered.check_witness(statutes)? {
            return Ok(offered);
        }
        let reason = if offered.statement.settled_by_a_case(verdict) {
            "the evaluator does not confirm the case offered as a witness"
        } else {
            "no single case can settle this statement with this verdict"
        };
        Ok(Self::new(
            offered.statement,
            Verdict::Open,
            Evidence::Unknown {
                reason: reason.to_string(),
            },
        ))
    }

    /// Records the abstractions ([`crate::formal::Abstraction::id`]) the
    /// verdict depends on.
    #[must_use]
    pub fn with_abstractions(mut self, ids: Vec<String>) -> Self {
        self.abstractions = ids;
        self
    }

    /// Records the assumptions ([`crate::formal::Assumption::text`]) the
    /// verdict depends on.
    #[must_use]
    pub fn with_assumptions(mut self, texts: Vec<String>) -> Self {
        self.assumptions = texts;
        self
    }

    /// Records the structural hash of the specification the engine worked
    /// on ([`crate::formal::Digests::spec`]).
    #[must_use]
    pub fn with_spec_digest(mut self, digest: String) -> Self {
        self.spec_digest = Some(digest);
        self
    }

    /// The format version.
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// What is said.
    #[must_use]
    pub fn statement(&self) -> &Statement {
        &self.statement
    }

    /// The answer.
    #[must_use]
    pub fn verdict(&self) -> Verdict {
        self.verdict
    }

    /// The evidence.
    #[must_use]
    pub fn evidence(&self) -> &Evidence {
        &self.evidence
    }

    /// The abstractions the verdict depends on.
    #[must_use]
    pub fn abstractions(&self) -> &[String] {
        &self.abstractions
    }

    /// The assumptions the verdict depends on.
    #[must_use]
    pub fn assumptions(&self) -> &[String] {
        &self.assumptions
    }

    /// The structural hash of the specification, when recorded.
    #[must_use]
    pub fn spec_digest(&self) -> Option<&str> {
        self.spec_digest.as_deref()
    }

    /// The trust label of this certificate.
    ///
    /// * A replayed case is [`Trust::EvaluatorReplayed`] when a single case
    ///   can settle the statement with this verdict; the evaluator ran the
    ///   real conditions, so abstractions play no part. A case offered for
    ///   a verdict no case can settle is [`Trust::Unsupported`].
    /// * A kernel-checked proof or a solver report that depends on an
    ///   abstraction or an assumption is [`Trust::ModuloAbstractions`].
    /// * An open verdict is never more than [`Trust::Unknown`].
    /// * A certificate in a format version other than
    ///   [`crate::formal::FORMAL_VERSION`] is [`Trust::Unsupported`]: its
    ///   words may not mean what they mean here.
    #[must_use]
    pub fn trust(&self) -> Trust {
        let conditional = !self.abstractions.is_empty() || !self.assumptions.is_empty();
        if self.version != FORMAL_VERSION {
            return Trust::Unsupported;
        }
        match &self.evidence {
            Evidence::Unsupported { .. } => Trust::Unsupported,
            Evidence::Unknown { .. } => Trust::Unknown,
            _ if self.verdict == Verdict::Open => Trust::Unknown,
            Evidence::Replayed { .. } => {
                if self.statement.settled_by_a_case(self.verdict) {
                    Trust::EvaluatorReplayed
                } else {
                    Trust::Unsupported
                }
            }
            _ if conditional => Trust::ModuloAbstractions,
            Evidence::KernelChecked {
                checker, version, ..
            } => Trust::KernelChecked {
                checker: checker.clone(),
                version: version.clone(),
            },
            Evidence::SolverReported { .. } => Trust::SolverReported,
        }
    }

    /// Whether this result counts as established. This is the only place
    /// that decides it, and it says no to everything that was not checked:
    /// yes for a proof checked by a kernel that depends on no abstraction
    /// and no assumption, yes for a case replayed through the evaluator
    /// that settles the statement; no for a solver's report, for anything
    /// modulo abstractions, for unknown and for unsupported.
    ///
    /// It judges the label, not the truth of the label: see
    /// [`Certificate::check_witness`] for what can be checked again here,
    /// and the checker named in the evidence for the rest.
    #[must_use]
    pub fn is_established(&self) -> bool {
        matches!(
            self.trust(),
            Trust::KernelChecked { .. } | Trust::EvaluatorReplayed
        )
    }

    /// Checks that the certificate speaks about `statutes`: every statute
    /// of its statement is among them with the recorded digest.
    ///
    /// # Errors
    ///
    /// [`FormalError::Binding`] naming the first statute that is missing or
    /// has changed, or the format version when it is not
    /// [`crate::formal::FORMAL_VERSION`].
    pub fn check_binding(&self, statutes: &[Statute]) -> Result<(), FormalError> {
        if self.version != FORMAL_VERSION {
            return Err(FormalError::Binding {
                detail: format!(
                    "the certificate is in format version {}, this is version {FORMAL_VERSION}",
                    self.version
                ),
            });
        }
        for r in self.statement.statutes() {
            r.find(statutes)?;
        }
        Ok(())
    }

    /// Runs the ordinary evaluator on the replayed case and answers whether
    /// it shows what the certificate says. `Ok(false)` also when the
    /// evidence is no replayed case or no case can settle the verdict.
    ///
    /// # Errors
    ///
    /// [`FormalError::Binding`] when the statutes are not the ones the
    /// certificate names.
    pub fn check_witness(&self, statutes: &[Statute]) -> Result<bool, FormalError> {
        self.check_binding(statutes)?;
        match &self.evidence {
            Evidence::Replayed { witness } if self.statement.settled_by_a_case(self.verdict) => {
                self.statement.shown_by(statutes, witness)
            }
            _ => Ok(false),
        }
    }
}
