//! What a check answers: one outcome per declaration Legalis expected.

use legalis_core::formal::lean::{LeanModule, ProfileViolation};

/// What Legalis expects a source to declare, and what each declaration
/// must say.
///
/// The definitions are those of a [`LeanModule`] written by
/// `legalis_core::formal::lean::emit`: the checker elaborates the module
/// text on its own (the *reference*) and requires every definition of the
/// source to be the same kernel term. Each expected theorem has a name
/// and a statement; the statement is elaborated in the reference and the
/// theorem of the source must state exactly that proposition. A source
/// therefore cannot prove something easier under an expected name, nor
/// change a definition a theorem talks about.
///
/// ```
/// use legalis_core::formal::{lower, lean::{emit, LeanOptions}};
/// use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
/// use legalis_formal::lean::Expected;
///
/// let statute = Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "aid"))
///     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
/// let module = emit(lower(&[statute]).unwrap().spec(), &LeanOptions::new()).unwrap();
/// let expected = Expected::from_module(&module)
///     .with_theorem("can_apply", "∃ a : Prop, ∃ n : Nat, Legalis.Spec.s_aid.applies a n");
/// assert_eq!(expected.theorems()[0].name(), "Legalis.Spec.can_apply");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Expected {
    pub(crate) namespace: String,
    pub(crate) definitions_source: String,
    pub(crate) definitions: Vec<String>,
    pub(crate) theorems: Vec<ExpectedTheorem>,
}

/// One theorem Legalis expects.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExpectedTheorem {
    pub(crate) name: String,
    pub(crate) statement: String,
}

impl ExpectedTheorem {
    /// The fully qualified name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The statement, as Lean text read inside the module namespace.
    #[must_use]
    pub fn statement(&self) -> &str {
        &self.statement
    }
}

impl Expected {
    /// The definitions of `module`, and no theorem yet.
    #[must_use]
    pub fn from_module(module: &LeanModule) -> Self {
        Self {
            namespace: module.namespace().to_string(),
            definitions_source: module.text().to_string(),
            definitions: module
                .definitions()
                .into_iter()
                .map(str::to_string)
                .collect(),
            theorems: Vec::new(),
        }
    }

    /// The same expectation with one more theorem: `name` relative to the
    /// module namespace, `statement` read inside it.
    ///
    /// The statement must be one proposition on its own: [`super::check`]
    /// refuses the whole check ([`CheckError::Statement`]) when it has a
    /// comment, a command keyword, `:=` or unbalanced brackets, so a
    /// statement taken from a party that is not trusted (the lemma
    /// statements of a stored proof) cannot change another statement.
    #[must_use]
    pub fn with_theorem(mut self, name: &str, statement: &str) -> Self {
        self.theorems.push(ExpectedTheorem {
            name: format!("{}.{name}", self.namespace),
            statement: statement.to_string(),
        });
        self
    }

    /// The namespace of the module.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The fully qualified names of the expected definitions.
    #[must_use]
    pub fn definitions(&self) -> &[String] {
        &self.definitions
    }

    /// The expected theorems.
    #[must_use]
    pub fn theorems(&self) -> &[ExpectedTheorem] {
        &self.theorems
    }

    /// Every expected name: definitions, then theorems.
    pub(crate) fn names(&self) -> impl Iterator<Item = (&str, DeclarationKind)> {
        self.definitions
            .iter()
            .map(|n| (n.as_str(), DeclarationKind::Definition))
            .chain(
                self.theorems
                    .iter()
                    .map(|t| (t.name.as_str(), DeclarationKind::Theorem)),
            )
    }
}

/// The kind of an expected declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DeclarationKind {
    /// A `def` of the module.
    Definition,
    /// A `theorem`.
    Theorem,
}

/// Why a declaration is not proved (or, for a definition, not accepted).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The whole file was refused; [`CheckReport::problems`] says why.
    File,
    /// The source does not declare it.
    Missing,
    /// The kernel did not check it: the status the elaborator reported
    /// (`admitted`, `unsupported`, an elaboration error, ...).
    Status(String),
    /// It is not in the environment after elaboration.
    NotInEnvironment,
    /// A definition where a theorem was expected, or the reverse.
    KindMismatch,
    /// It depends on axioms outside the prelude's (`sorryAx` included).
    Axioms(Vec<String>),
    /// The definition is not the one the module defines.
    DefinitionMismatch,
    /// The theorem does not state the expected proposition.
    StatementMismatch,
    /// It passed every rule, but these other expected declarations did
    /// not; nothing counts until the set of checked declarations is the
    /// expected set.
    Incomplete(Vec<String>),
}

/// Why no answer could be given.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Undecided {
    /// The caller's timeout expired. The worker thread cannot be stopped; it
    /// keeps running detached until it ends by itself.
    Timeout,
    /// Too many workers of earlier checks that timed out are still
    /// running; no new worker was started.
    TooManyAbandonedWorkers {
        /// How many are still running.
        abandoned: usize,
        /// The limit.
        limit: usize,
    },
    /// Every worker slot was taken by running workers, and none was given
    /// back within the caller's timeout; no new worker was started.
    TooManyWorkers {
        /// How many workers were live.
        live: usize,
        /// The limit.
        limit: usize,
    },
    /// The kernel's deadline or fuel ran out before the declaration was
    /// checked.
    Budget,
    /// The worker ended without an answer (it panicked).
    WorkerLost(String),
}

/// The verdict on one expected declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    /// A theorem the kernel checked, under every rule.
    Proved,
    /// A definition the kernel checked, under every rule.
    Accepted,
    /// Not proved, for this reason.
    NotProved(Refusal),
    /// Neither proved nor refuted: no answer.
    Unknown(Undecided),
}

/// The outcome for one expected declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Outcome {
    pub(crate) name: String,
    pub(crate) kind: DeclarationKind,
    pub(crate) verdict: Verdict,
    pub(crate) axioms: Vec<String>,
}

impl Outcome {
    /// The fully qualified name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Definition or theorem.
    #[must_use]
    pub fn kind(&self) -> DeclarationKind {
        self.kind
    }

    /// The verdict.
    #[must_use]
    pub fn verdict(&self) -> &Verdict {
        &self.verdict
    }

    /// The axioms its kernel term depends on, sorted (empty when it did not
    /// reach the environment). The builtin operations of the prelude
    /// (`Nat.ble`, ...) are axioms of OxiLean's kernel.
    #[must_use]
    pub fn axioms(&self) -> &[String] {
        &self.axioms
    }

    /// Whether this is a theorem that was proved.
    #[must_use]
    pub fn is_proved(&self) -> bool {
        self.verdict == Verdict::Proved && self.kind == DeclarationKind::Theorem
    }
}

/// A problem that refuses the whole file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileProblem {
    /// A parse error. OxiLean drops a declaration it cannot parse without
    /// saying which, so any parse error refuses the file.
    Parse {
        /// 1-based line.
        line: u32,
        /// 1-based column (UTF-16 units).
        column: u32,
        /// The parser's message.
        message: String,
    },
    /// A command other than `def` or `theorem` (namespaces are not
    /// commands of their own).
    Command {
        /// Its keyword.
        keyword: String,
        /// 1-based line.
        line: u32,
    },
    /// A command without a name.
    Unnamed {
        /// 1-based line.
        line: u32,
    },
    /// A declaration of a prelude name or of a name under `Legalis.Core`.
    ReservedName {
        /// The name.
        name: String,
    },
    /// A constant of the prelude or a Core lemma is not what it was.
    PreludeChanged {
        /// The constant.
        name: String,
    },
    /// A declaration Legalis did not expect.
    Unexpected {
        /// The name.
        name: String,
    },
    /// The same name declared twice.
    Duplicate {
        /// The name.
        name: String,
    },
}

/// One diagnostic of the elaborator, as owned data.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Diagnostic {
    /// `error` or `warning`.
    pub severity: String,
    /// `parse`, `elaboration`, `kernel`, `sorry`, `unverified`, ...
    pub stage: String,
    /// The message.
    pub message: String,
    /// 1-based line.
    pub line: u32,
    /// 1-based column (UTF-16 units).
    pub column: u32,
}

/// The answer of [`super::check`]: one outcome per expected declaration,
/// in the order of [`Expected`] (definitions, then theorems).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckReport {
    pub(crate) outcomes: Vec<Outcome>,
    pub(crate) problems: Vec<FileProblem>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) budget_exhausted: bool,
}

impl CheckReport {
    /// The outcomes.
    #[must_use]
    pub fn outcomes(&self) -> &[Outcome] {
        &self.outcomes
    }

    /// The outcome of the declaration with this fully qualified name.
    #[must_use]
    pub fn outcome(&self, name: &str) -> Option<&Outcome> {
        self.outcomes.iter().find(|o| o.name == name)
    }

    /// Whether the theorem with this fully qualified name was proved.
    #[must_use]
    pub fn is_proved(&self, name: &str) -> bool {
        self.outcome(name).is_some_and(Outcome::is_proved)
    }

    /// The names of the proved theorems.
    #[must_use]
    pub fn proved(&self) -> Vec<&str> {
        self.outcomes
            .iter()
            .filter(|o| o.is_proved())
            .map(|o| o.name.as_str())
            .collect()
    }

    /// Whether every expected definition was accepted and every expected
    /// theorem proved.
    #[must_use]
    pub fn all_proved(&self) -> bool {
        !self.outcomes.is_empty()
            && self.outcomes.iter().all(|o| match o.kind {
                DeclarationKind::Definition => o.verdict == Verdict::Accepted,
                DeclarationKind::Theorem => o.verdict == Verdict::Proved,
            })
    }

    /// The problems that refused the whole file.
    #[must_use]
    pub fn problems(&self) -> &[FileProblem] {
        &self.problems
    }

    /// The diagnostics of the elaborator (errors and warnings).
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Whether the kernel's deadline or fuel ran out.
    #[must_use]
    pub fn budget_exhausted(&self) -> bool {
        self.budget_exhausted
    }

    /// The report in which every expected declaration is undecided.
    pub(crate) fn undecided(expected: &Expected, why: &Undecided) -> Self {
        Self {
            outcomes: expected
                .names()
                .map(|(name, kind)| Outcome {
                    name: name.to_string(),
                    kind,
                    verdict: Verdict::Unknown(why.clone()),
                    axioms: Vec::new(),
                })
                .collect(),
            problems: Vec::new(),
            diagnostics: Vec::new(),
            budget_exhausted: matches!(why, Undecided::Budget),
        }
    }
}

/// Why the check itself could not run (as opposed to a declaration that
/// is not proved).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CheckError {
    /// The source is outside the Core profile; no engine saw it.
    Refused(ProfileViolation),
    /// The expected definitions or statements do not check on their own
    /// (an error of the caller, not of the source).
    Reference(String),
    /// An expected statement is not one proposition on its own
    /// (`legalis_core::formal::lean::screen_statement`): it has a comment,
    /// a command keyword or `:=`, unbalanced brackets, or anything outside
    /// the profile. A statement is written into the reference text the
    /// checker elaborates, so such text could change what another
    /// statement says; nothing is checked.
    Statement {
        /// The fully qualified name of the theorem.
        theorem: String,
        /// Why the statement is refused.
        violation: ProfileViolation,
    },
    /// The prelude or the Core lemmas could not be built.
    Environment(String),
    /// The worker thread could not be started.
    Spawn(String),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(v) => write!(f, "the source is outside the Lean Core profile: {v}"),
            Self::Reference(d) => {
                write!(
                    f,
                    "the expected definitions or statements do not check: {d}"
                )
            }
            Self::Statement { theorem, violation } => {
                write!(
                    f,
                    "the statement expected of {theorem} is refused: {violation}"
                )
            }
            Self::Environment(d) => write!(f, "the checking environment could not be built: {d}"),
            Self::Spawn(d) => write!(f, "the worker thread could not be started: {d}"),
        }
    }
}

impl std::error::Error for CheckError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Refused(v) | Self::Statement { violation: v, .. } => Some(v),
            _ => None,
        }
    }
}
