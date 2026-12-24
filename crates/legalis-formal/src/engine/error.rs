//! Why the engine could not run, and why a certificate is refused.

use std::fmt;

use legalis_core::formal::FormalError;

/// A cargo feature of this crate that carries an engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Feature {
    /// `smt`: the OxiZ solver, which finds cases and reports "no case".
    Smt,
    /// `lean`: the OxiLean kernel, which checks proofs.
    Lean,
}

impl Feature {
    /// The name of the feature in `Cargo.toml`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Smt => "smt",
            Self::Lean => "lean",
        }
    }
}

impl fmt::Display for Feature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Why [`crate::engine::prove`] did not run. A run that could establish
/// nothing is an error, never an empty report that reads as "nothing
/// wrong".
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum EngineError {
    /// No engine is in use: the features named are off, or the options
    /// switched every engine off.
    NoEngine {
        /// The features whose engines are missing.
        missing: Vec<Feature>,
    },
    /// The options ask for an engine whose feature is not compiled in.
    MissingFeature {
        /// The feature.
        feature: Feature,
    },
    /// The kernel alone can only certify cases the caller supplies, and
    /// none was supplied.
    NothingToCertify {
        /// The feature whose engine would find cases.
        missing: Feature,
    },
    /// No statute was given.
    NoStatutes,
    /// An option names a statute position outside the list.
    NoStatute {
        /// The position.
        index: usize,
    },
    /// The statutes could not be read formally.
    Formal(FormalError),
    /// The solver could not be set up for the statutes.
    Solver {
        /// Why.
        detail: String,
    },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoEngine { missing } => {
                let names: Vec<&str> = missing.iter().map(|m| m.name()).collect();
                write!(
                    f,
                    "no engine is in use: enable the feature(s) {} of legalis-formal",
                    names.join(" and ")
                )
            }
            Self::MissingFeature { feature } => write!(
                f,
                "the options ask for an engine that is not built: enable the feature {feature} of legalis-formal"
            ),
            Self::NothingToCertify { missing } => write!(
                f,
                "the kernel alone certifies supplied cases and none was supplied; supply cases or enable the feature {missing} to find them"
            ),
            Self::NoStatutes => f.write_str("no statute was given"),
            Self::NoStatute { index } => write!(f, "no statute at position {index}"),
            Self::Formal(e) => write!(f, "the statutes could not be read formally: {e}"),
            Self::Solver { detail } => write!(f, "the solver could not be set up: {detail}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<FormalError> for EngineError {
    fn from(e: FormalError) -> Self {
        Self::Formal(e)
    }
}

/// Why a certificate is refused by [`crate::engine::reverify`] or cannot
/// be read by [`crate::engine::EngineCertificate::from_json`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rejection {
    /// The text is not a certificate of this format.
    Format {
        /// What is wrong.
        detail: String,
    },
    /// The certificate is in another version of the format.
    Version {
        /// The version found.
        found: u32,
        /// The version this crate reads.
        supported: u32,
    },
    /// The statutes given are not the statutes the certificate is about
    /// (one is missing, or its content digest changed).
    StatutesChanged {
        /// Which, and how.
        detail: String,
    },
    /// Legalis reads the statutes differently today: the digest of the
    /// formal specification is not the recorded one.
    SpecChanged {
        /// The recorded digest.
        recorded: String,
        /// The digest today.
        today: String,
    },
    /// A statement of the stored proof is not what Legalis would state
    /// today for this claim and case.
    StatementChanged {
        /// The theorem.
        theorem: String,
    },
    /// The stored case does not show what the certificate says when the
    /// evaluator is run on it.
    WitnessFails {
        /// What the evaluator answered.
        detail: String,
    },
    /// A case of a solver core does not show that its member is needed.
    CoreWitnessFails {
        /// The member.
        member: String,
    },
    /// The digest of the stored proof text is not the recorded one.
    ProofDigest {
        /// What differs.
        detail: String,
    },
    /// The kernel does not accept the stored proof.
    ProofFails {
        /// Why.
        detail: String,
    },
    /// The solver, asked again, finds a case that the evaluator confirms
    /// where the certificate reports that there is none.
    Contradicted {
        /// The case found, in words.
        detail: String,
    },
    /// The certificate contradicts itself (kernel evidence without a
    /// proof, a proof without a theorem that states the claim, a verdict
    /// no case can settle, a provision the question does not have).
    Malformed {
        /// What is inconsistent.
        detail: String,
    },
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format { detail } => write!(f, "not a certificate of this format: {detail}"),
            Self::Version { found, supported } => write!(
                f,
                "certificate format version {found}; this crate reads version {supported}"
            ),
            Self::StatutesChanged { detail } => write!(f, "the statutes changed: {detail}"),
            Self::SpecChanged { recorded, today } => write!(
                f,
                "the formal reading changed: recorded {recorded}, today {today}"
            ),
            Self::StatementChanged { theorem } => write!(
                f,
                "theorem {theorem} does not state what Legalis states today"
            ),
            Self::WitnessFails { detail } => {
                write!(f, "the stored case does not show it: {detail}")
            }
            Self::CoreWitnessFails { member } => {
                write!(
                    f,
                    "the case for core member '{member}' does not show it is needed"
                )
            }
            Self::ProofDigest { detail } => write!(f, "the proof digest does not match: {detail}"),
            Self::ProofFails { detail } => {
                write!(f, "the kernel does not accept the proof: {detail}")
            }
            Self::Contradicted { detail } => write!(
                f,
                "the solver, asked again, finds a case the evaluator confirms: {detail}"
            ),
            Self::Malformed { detail } => write!(f, "inconsistent certificate: {detail}"),
        }
    }
}

impl std::error::Error for Rejection {}
