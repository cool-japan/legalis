//! What the generator returns: theorems, and the options they were made
//! with.
//!
//! ```
//! use legalis_core::formal::lean::ProfileLimits;
//! use legalis_core::formal::proof::ProofOptions;
//!
//! let options = ProofOptions::new()
//!     .with_label("art709_applies")
//!     .unwrap()
//!     .with_limits(ProfileLimits::default().with_operators(128));
//! assert_eq!(options.label(), "art709_applies");
//! assert_eq!(options.limits().max_operators(), 128);
//! ```

use super::error::ProofError;
use super::goal::Measure;
use crate::formal::lean::ProfileLimits;

/// The label used when none is asked for.
pub const DEFAULT_LABEL: &str = "claim";

/// The longest label, in bytes.
pub const MAX_LABEL_BYTES: usize = 64;

/// A claim over more binders than this gets no existential theorem unless
/// [`ProofOptions::with_existential_binders`] says otherwise.
pub const DEFAULT_EXISTENTIAL_BINDERS: usize = 24;

/// Options of the prover.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProofOptions {
    label: String,
    limits: ProfileLimits,
    existential_binders: usize,
}

impl Default for ProofOptions {
    fn default() -> Self {
        Self {
            label: DEFAULT_LABEL.to_string(),
            limits: ProfileLimits::default(),
            existential_binders: DEFAULT_EXISTENTIAL_BINDERS,
        }
    }
}

impl ProofOptions {
    /// The default options: label [`DEFAULT_LABEL`], the default limits of
    /// the profile, an existential theorem up to
    /// [`DEFAULT_EXISTENTIAL_BINDERS`] binders.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The label: the theorems of a script are named `t_<label>`,
    /// `t_<label>_exists` and `t_<label>_l<n>`.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The limits every theorem is held to.
    #[must_use]
    pub fn limits(&self) -> ProfileLimits {
        self.limits
    }

    /// The most binders of a claim that still gets an existential theorem.
    #[must_use]
    pub fn existential_binders(&self) -> usize {
        self.existential_binders
    }

    /// The same options with another label: 1 to [`MAX_LABEL_BYTES`] ASCII
    /// letters, digits and `_`. Two scripts for one source need two
    /// labels.
    ///
    /// # Errors
    ///
    /// [`ProofError::InvalidLabel`].
    pub fn with_label(mut self, label: &str) -> Result<Self, ProofError> {
        let refuse = |reason: &str| ProofError::InvalidLabel {
            label: label.chars().take(MAX_LABEL_BYTES).collect(),
            reason: reason.to_string(),
        };
        if label.is_empty() || label.len() > MAX_LABEL_BYTES {
            return Err(refuse("it must have between 1 and 64 characters"));
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(refuse("only ASCII letters, digits and _ are allowed"));
        }
        self.label = label.to_string();
        Ok(self)
    }

    /// The same options with other limits. A script made under smaller
    /// limits is split into more lemmas; it is valid under larger ones.
    #[must_use]
    pub fn with_limits(mut self, limits: ProfileLimits) -> Self {
        self.limits = limits;
        self
    }

    /// The same options with another bound on the binders of the
    /// existential theorem (0: never write one).
    #[must_use]
    pub fn with_existential_binders(mut self, binders: usize) -> Self {
        self.existential_binders = binders;
        self
    }
}

/// What a theorem of a script is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    /// A step: a definition or a part of one, proved or refuted on the
    /// case. Its statement was written by the generator and carries no
    /// claim of its own.
    Lemma,
    /// The claim with the values of the case as arguments. Its statement
    /// is [`super::Claim::instance_statement`].
    Instance,
    /// `∃ facts, ...`, closed with the case as witness. Its statement is
    /// [`super::Claim::closed_statement`].
    Existential,
    /// `∀ facts, ...`. Its statement is
    /// [`super::Claim::closed_statement`].
    Universal,
}

/// One theorem: a name, a statement and a proof term, all in the Lean Core
/// profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theorem {
    name: String,
    qualified: String,
    statement: String,
    proof: String,
    role: Role,
}

impl Theorem {
    pub(super) fn new(
        namespace: &str,
        name: String,
        statement: String,
        proof: String,
        role: Role,
    ) -> Self {
        Self {
            qualified: format!("{namespace}.{name}"),
            name,
            statement,
            proof,
            role,
        }
    }

    /// The name relative to the namespace of the module (the name the
    /// theorem is declared with).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The fully qualified (kernel) name.
    #[must_use]
    pub fn qualified_name(&self) -> &str {
        &self.qualified
    }

    /// The statement.
    #[must_use]
    pub fn statement(&self) -> &str {
        &self.statement
    }

    /// The proof term.
    #[must_use]
    pub fn proof(&self) -> &str {
        &self.proof
    }

    /// What the theorem is for.
    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }

    /// The declaration: `theorem name : statement :=` and the term.
    #[must_use]
    pub fn text(&self) -> String {
        format!(
            "theorem {} : {} :=\n  {}\n",
            self.name, self.statement, self.proof
        )
    }

    /// The size of the declaration as the profile screen counts it.
    pub(super) fn measure(&self) -> Measure {
        Measure::of(&self.statement).beside(Measure::of(&self.proof))
    }
}

/// Whether a script states its claim as an existential theorem.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Closing {
    /// The existential theorem is in the script.
    Stated,
    /// The claim has no fact to quantify over: the instance theorem is the
    /// closed statement itself.
    NotNeeded,
    /// Not written: the claim has more binders than the options allow. The
    /// instance theorem stands for the claim.
    Omitted {
        /// The binders of the claim.
        binders: usize,
        /// The bound of the options.
        limit: usize,
    },
    /// Not written: the existential theorem would pass a size limit of the
    /// profile. The instance theorem stands for the claim.
    TooLarge,
    /// The claim is about every case: there is no instance to close.
    Universal,
}

/// A proof script: lemmas, then the theorem that states the claim.
///
/// A script proves nothing by existing. It counts when a checker has
/// accepted every theorem of it under the acceptance rule, with the
/// statements of [`ProofScript::instance`], [`ProofScript::existential`]
/// and [`ProofScript::universal`] taken from the [`super::Claim`] and not
/// from the script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofScript {
    pub(super) lemmas: Vec<Theorem>,
    pub(super) main: Theorem,
    pub(super) existential: Option<Theorem>,
    pub(super) closing: Closing,
    pub(super) split: bool,
    pub(super) abstractions: Vec<String>,
    pub(super) assumptions: Vec<String>,
}

impl ProofScript {
    /// Every theorem, in the order of the text: each one refers only to
    /// theorems before it.
    pub fn theorems(&self) -> impl Iterator<Item = &Theorem> {
        self.lemmas
            .iter()
            .chain(std::iter::once(&self.main))
            .chain(self.existential.iter())
    }

    /// The number of theorems.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lemmas.len() + 1 + usize::from(self.existential.is_some())
    }

    /// Never true: a script has the theorem of its claim.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The theorem that states the claim with the values of the case;
    /// `None` for a claim about every case.
    #[must_use]
    pub fn instance(&self) -> Option<&Theorem> {
        (self.main.role() == Role::Instance).then_some(&self.main)
    }

    /// The theorem `∀ facts, ...`; `None` for a claim about some case.
    #[must_use]
    pub fn universal(&self) -> Option<&Theorem> {
        (self.main.role() == Role::Universal).then_some(&self.main)
    }

    /// The theorem `∃ facts, ...`, when it was written (see
    /// [`ProofScript::closing`]).
    #[must_use]
    pub fn existential(&self) -> Option<&Theorem> {
        self.existential.as_ref()
    }

    /// The theorem that states the claim in the form that depends on the
    /// case least: the existential or universal theorem when there is one,
    /// the instance theorem otherwise.
    #[must_use]
    pub fn conclusion(&self) -> &Theorem {
        self.existential.as_ref().unwrap_or(&self.main)
    }

    /// Whether the existential theorem was written, and if not, why.
    #[must_use]
    pub fn closing(&self) -> &Closing {
        &self.closing
    }

    /// Whether parts of definitions were moved into lemmas of their own to
    /// stay within the limits of the profile.
    #[must_use]
    pub fn is_split(&self) -> bool {
        self.split
    }

    /// The abstractions the claim depends on
    /// ([`super::Claim::abstractions`]).
    #[must_use]
    pub fn abstractions(&self) -> &[String] {
        &self.abstractions
    }

    /// The assumptions the claim depends on
    /// ([`super::Claim::assumptions`]).
    #[must_use]
    pub fn assumptions(&self) -> &[String] {
        &self.assumptions
    }

    /// The theorems as Lean text, to be placed after the module with
    /// [`crate::formal::lean::LeanModule::with_theorems`].
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        for theorem in self.theorems() {
            out.push_str(&theorem.text());
            out.push('\n');
        }
        out
    }
}
