//! The certificate of one obligation: the label and evidence of
//! `legalis_core::formal::Certificate`, with everything needed to check
//! it again from scratch, in a versioned serialised form.

use legalis_core::formal::{CaseContext, Certificate, FORMAL_VERSION, StatuteRef};
use legalis_crypto::hash::Transcript;
use serde::{Deserialize, Serialize};

use super::error::Rejection;
use super::options::EngineLimits;
use super::provision::Provision;

/// The format tag of a serialised certificate.
pub const CERTIFICATE_FORMAT: &str = "legalis-formal/certificate";

/// The version of the format this crate writes and reads.
pub const CERTIFICATE_VERSION: u32 = 1;

/// The domain of the digest of a proof text ([`proof_digest`]).
pub const PROOF_DOMAIN: &str = "legalis/formal/proof/v1";

/// The name of the proof checker in certificates.
pub const KERNEL_CHECKER: &str = "oxilean-kernel";

/// The version of the proof checker this crate is built against.
pub const KERNEL_VERSION: &str = "0.1.7";

/// The digest of a proof text, as recorded in
/// `Evidence::KernelChecked::proof`: SHA-256 over the text under the
/// domain [`PROOF_DOMAIN`], hexadecimal.
///
/// ```
/// let digest = legalis_formal::engine::proof_digest("theorem t : True := True.intro").unwrap();
/// assert_eq!(digest.len(), 64);
/// ```
///
/// # Errors
///
/// [`Rejection::ProofDigest`] if the digest cannot be computed.
pub fn proof_digest(text: &str) -> Result<String, Rejection> {
    let fail = |e: legalis_crypto::CryptoError| Rejection::ProofDigest {
        detail: e.to_string(),
    };
    let mut transcript = Transcript::new(PROOF_DOMAIN).map_err(fail)?;
    transcript.append("text", text.as_bytes());
    Ok(transcript.finalize_sha256().map_err(fail)?.to_hex())
}

/// Where the case of a result came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum WitnessSource {
    /// The supplied case at this position of the options.
    Supplied(usize),
    /// Found by the solver.
    Solver,
}

/// The role of a theorem of a stored proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TheoremRole {
    /// A lemma: its statement claims nothing and is taken from the proof.
    Lemma,
    /// The claim with the values of the case: its statement is derived
    /// again from the statutes and the case on re-verification.
    Instance,
    /// The claim closed by an existential quantifier: its statement is
    /// derived again from the statutes alone.
    Existential,
}

/// One theorem of a stored proof.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TheoremRecord {
    name: String,
    role: TheoremRole,
    statement: String,
}

impl TheoremRecord {
    #[cfg(feature = "lean")]
    pub(crate) fn new(name: String, role: TheoremRole, statement: String) -> Self {
        Self {
            name,
            role,
            statement,
        }
    }

    /// The name, relative to the namespace of the module.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The role.
    #[must_use]
    pub fn role(&self) -> TheoremRole {
        self.role
    }

    /// The statement as it was checked.
    #[must_use]
    pub fn statement(&self) -> &str {
        &self.statement
    }
}

/// A proof the kernel accepted: the text, its theorems, its digest and
/// what it holds modulo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct KernelRecord {
    checker: String,
    version: String,
    profile_version: u32,
    theorems: Vec<TheoremRecord>,
    text: String,
    digest: String,
    modulo: Vec<String>,
}

impl KernelRecord {
    #[cfg(feature = "lean")]
    pub(crate) fn new(
        theorems: Vec<TheoremRecord>,
        text: String,
        digest: String,
        modulo: Vec<String>,
    ) -> Self {
        Self {
            checker: KERNEL_CHECKER.to_string(),
            version: KERNEL_VERSION.to_string(),
            profile_version: legalis_core::formal::lean::LEAN_PROFILE_VERSION,
            theorems,
            text,
            digest,
            modulo,
        }
    }

    /// The checker.
    #[must_use]
    pub fn checker(&self) -> &str {
        &self.checker
    }

    /// Its version.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The version of the Lean Core profile the text was written in.
    #[must_use]
    pub fn profile_version(&self) -> u32 {
        self.profile_version
    }

    /// The theorems, in the order of the text.
    #[must_use]
    pub fn theorems(&self) -> &[TheoremRecord] {
        &self.theorems
    }

    /// The proof text (the theorems; the definitions are emitted again).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The digest of the text ([`proof_digest`]).
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// The abstractions and assumptions the proof holds modulo; when any
    /// is listed, the proof does not lift the label of the result.
    #[must_use]
    pub fn modulo(&self) -> &[String] {
        &self.modulo
    }
}

/// Whether a member of a solver core was shown to be needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CoreMinimality {
    /// Without it the other members hold in the case
    /// [`CoreRecord::needed_by`], replayed through the evaluator.
    Shown,
    /// The check without it ended without a confirmed case.
    Unproven {
        /// Why.
        reason: String,
    },
    /// The budget ran out before it was checked.
    NotExamined,
}

/// One member of the core of a "no case" result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CoreRecord {
    provision: Provision,
    text: String,
    minimality: CoreMinimality,
    needed_by: Option<CaseContext>,
}

impl CoreRecord {
    #[cfg(feature = "smt")]
    pub(crate) fn new(
        provision: Provision,
        text: String,
        minimality: CoreMinimality,
        needed_by: Option<CaseContext>,
    ) -> Self {
        Self {
            provision,
            text,
            minimality,
            needed_by,
        }
    }

    /// The provision.
    #[must_use]
    pub fn provision(&self) -> &Provision {
        &self.provision
    }

    /// The provision in words.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether it was shown to be needed.
    #[must_use]
    pub fn minimality(&self) -> &CoreMinimality {
        &self.minimality
    }

    /// The case in which every other member holds, when shown.
    #[must_use]
    pub fn needed_by(&self) -> Option<&CaseContext> {
        self.needed_by.as_ref()
    }
}

/// The budgets a result was reached with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LimitsRecord {
    solver_used: bool,
    kernel_used: bool,
    solver_timeout_ms: u64,
    solver_conflicts: u64,
    solver_decisions: u64,
    core_solves: u64,
    kernel_timeout_ms: u64,
    kernel_deadline_ms: u64,
    kernel_fuel: u64,
    profile_operators: u64,
    profile_nesting: u64,
    profile_source_bytes: u64,
    existential_binders: u64,
}

fn millis(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn wide(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

impl LimitsRecord {
    pub(crate) fn of(limits: &EngineLimits, solver_used: bool, kernel_used: bool) -> Self {
        let profile = limits.profile();
        Self {
            solver_used,
            kernel_used,
            solver_timeout_ms: millis(limits.solver_timeout()),
            solver_conflicts: limits.solver_conflicts(),
            solver_decisions: limits.solver_decisions(),
            core_solves: wide(limits.core_solves()),
            kernel_timeout_ms: millis(limits.kernel_timeout()),
            kernel_deadline_ms: millis(limits.kernel_deadline()),
            kernel_fuel: limits.kernel_fuel(),
            profile_operators: wide(profile.max_operators()),
            profile_nesting: wide(profile.max_nesting()),
            profile_source_bytes: wide(profile.max_source_bytes()),
            existential_binders: wide(limits.existential_binders()),
        }
    }

    /// Whether the solver was in use.
    #[must_use]
    pub fn solver_used(&self) -> bool {
        self.solver_used
    }

    /// Whether the kernel was in use.
    #[must_use]
    pub fn kernel_used(&self) -> bool {
        self.kernel_used
    }

    /// The solver's time limit per call, in milliseconds.
    #[must_use]
    pub fn solver_timeout_ms(&self) -> u64 {
        self.solver_timeout_ms
    }

    /// The solver's conflict limit.
    #[must_use]
    pub fn solver_conflicts(&self) -> u64 {
        self.solver_conflicts
    }

    /// The solver's decision limit.
    #[must_use]
    pub fn solver_decisions(&self) -> u64 {
        self.solver_decisions
    }

    /// The solves allowed for a core.
    #[must_use]
    pub fn core_solves(&self) -> u64 {
        self.core_solves
    }

    /// The kernel's time limit, in milliseconds.
    #[must_use]
    pub fn kernel_timeout_ms(&self) -> u64 {
        self.kernel_timeout_ms
    }

    /// The kernel's deadline, in milliseconds.
    #[must_use]
    pub fn kernel_deadline_ms(&self) -> u64 {
        self.kernel_deadline_ms
    }

    /// The kernel's fuel.
    #[must_use]
    pub fn kernel_fuel(&self) -> u64 {
        self.kernel_fuel
    }

    /// The profile's operators per declaration.
    #[must_use]
    pub fn profile_operators(&self) -> u64 {
        self.profile_operators
    }

    /// The profile's nesting.
    #[must_use]
    pub fn profile_nesting(&self) -> u64 {
        self.profile_nesting
    }

    /// The profile's source bytes.
    #[must_use]
    pub fn profile_source_bytes(&self) -> u64 {
        self.profile_source_bytes
    }

    /// The facts allowed in an existential theorem.
    #[must_use]
    pub fn existential_binders(&self) -> u64 {
        self.existential_binders
    }
}

/// The certificate of one obligation.
///
/// [`EngineCertificate::core`] is the certificate of `legalis_core::formal`
/// with the statement, the verdict, the evidence and the trust label (it
/// alone answers "established?"). Around it: the statutes it is about (by
/// id and content digest, in the order they were lowered), the case that
/// shows it, the proof the kernel accepted, the core of a "no case"
/// result with a case for each member, and the budgets. Serialised by
/// [`EngineCertificate::to_json`], read back by
/// [`EngineCertificate::from_json`], checked again by
/// [`crate::engine::reverify`]. No field holds a time or a random value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EngineCertificate {
    format: String,
    version: u32,
    formal_version: u32,
    engine: String,
    statutes: Vec<StatuteRef>,
    certificate: Certificate,
    witness: Option<CaseContext>,
    source: Option<WitnessSource>,
    kernel: Option<KernelRecord>,
    core: Vec<CoreRecord>,
    core_confirmed: bool,
    limits: LimitsRecord,
}

/// What a header says before the rest is read.
#[derive(Deserialize)]
struct Header {
    format: String,
    version: u32,
}

/// The parts of a certificate, as the pipeline assembles them.
pub(crate) struct Parts {
    pub(crate) statutes: Vec<StatuteRef>,
    pub(crate) certificate: Certificate,
    pub(crate) witness: Option<CaseContext>,
    pub(crate) source: Option<WitnessSource>,
    pub(crate) kernel: Option<KernelRecord>,
    pub(crate) core: Vec<CoreRecord>,
    pub(crate) core_confirmed: bool,
    pub(crate) limits: LimitsRecord,
}

impl EngineCertificate {
    pub(crate) fn new(parts: Parts) -> Self {
        Self {
            format: CERTIFICATE_FORMAT.to_string(),
            version: CERTIFICATE_VERSION,
            formal_version: FORMAL_VERSION,
            engine: format!("legalis-formal {}", env!("CARGO_PKG_VERSION")),
            statutes: parts.statutes,
            certificate: parts.certificate,
            witness: parts.witness,
            source: parts.source,
            kernel: parts.kernel,
            core: parts.core,
            core_confirmed: parts.core_confirmed,
            limits: parts.limits,
        }
    }

    /// The certificate of `legalis_core::formal`: statement, verdict,
    /// evidence, label.
    #[must_use]
    pub fn core(&self) -> &Certificate {
        &self.certificate
    }

    /// The format version.
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The version of `legalis_core::formal` the statement is written in.
    #[must_use]
    pub fn formal_version(&self) -> u32 {
        self.formal_version
    }

    /// The crate and version that wrote the certificate.
    #[must_use]
    pub fn engine(&self) -> &str {
        &self.engine
    }

    /// The statutes, in the order they were lowered.
    #[must_use]
    pub fn statutes(&self) -> &[StatuteRef] {
        &self.statutes
    }

    /// The case that shows the result, if one was found or supplied.
    #[must_use]
    pub fn witness(&self) -> Option<&CaseContext> {
        self.witness.as_ref()
    }

    /// Where the case came from.
    #[must_use]
    pub fn source(&self) -> Option<WitnessSource> {
        self.source
    }

    /// The proof the kernel accepted, if any.
    #[must_use]
    pub fn kernel(&self) -> Option<&KernelRecord> {
        self.kernel.as_ref()
    }

    /// The core of a "no case" result.
    #[must_use]
    pub fn core_members(&self) -> &[CoreRecord] {
        &self.core
    }

    /// Whether the solver reported the final core unsatisfiable again.
    #[must_use]
    pub fn core_confirmed(&self) -> bool {
        self.core_confirmed
    }

    /// The budgets.
    #[must_use]
    pub fn limits(&self) -> &LimitsRecord {
        &self.limits
    }

    /// The certificate as JSON (fields in a fixed order; no time, no
    /// random value).
    ///
    /// # Errors
    ///
    /// [`Rejection::Format`] if it cannot be written.
    pub fn to_json(&self) -> Result<String, Rejection> {
        serde_json::to_string_pretty(self).map_err(|e| Rejection::Format {
            detail: e.to_string(),
        })
    }

    /// Reads a certificate written by [`EngineCertificate::to_json`]. The
    /// format tag and version are read first: a certificate of another
    /// format or version is refused before anything else is believed.
    /// Reading checks nothing else: see [`crate::engine::reverify`].
    ///
    /// # Errors
    ///
    /// [`Rejection::Format`] or [`Rejection::Version`].
    pub fn from_json(text: &str) -> Result<Self, Rejection> {
        let header: Header = serde_json::from_str(text).map_err(|e| Rejection::Format {
            detail: e.to_string(),
        })?;
        if header.format != CERTIFICATE_FORMAT {
            return Err(Rejection::Format {
                detail: format!(
                    "format tag {:?}, expected {CERTIFICATE_FORMAT:?}",
                    header.format
                ),
            });
        }
        if header.version != CERTIFICATE_VERSION {
            return Err(Rejection::Version {
                found: header.version,
                supported: CERTIFICATE_VERSION,
            });
        }
        serde_json::from_str(text).map_err(|e| Rejection::Format {
            detail: e.to_string(),
        })
    }
}
