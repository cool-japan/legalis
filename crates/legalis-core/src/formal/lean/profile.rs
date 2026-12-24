//! The Lean Core profile: the part of Lean that Legalis emits and that the
//! in-process kernel check accepts, as a lexical screen.
//!
//! The profile was fixed by running the published OxiLean elaborator and
//! kernel (0.1.7) on more than a hundred inputs, and the emitted files were
//! compiled with Lean 4.37 as well. Everything outside it is refused here,
//! before any engine reads the text: a construct the engines handle badly
//! (a `sorry`, an `axiom`, a tactic block, a notation that rewrites the rest
//! of the file, a term deep enough to overflow a stack) never reaches them.
//!
//! The screen is a whitelist. Outside comments, a source may contain only
//! ASCII letters, digits, `_`, `'`, `.`, spaces, line breaks, the
//! punctuation `( ) : = > ,` and the symbols `∧ ∨ → ↔ ¬ ∃ ∀ ⟨ ⟩`. Words
//! are checked against [`FORBIDDEN_WORDS`] part by part (`a.b.c` is three
//! parts); among the built-in operations only `Nat.ble`, `Nat.beq` and
//! `Nat.blt` are allowed; names under [`RESERVED_NAMESPACE`] are refused,
//! except the two lemmas of [`CORE_LEMMAS`]. Numerals must lie below
//! `2^64`.
//!
//! Sizes are bounded per declaration: bracket nesting, operators, term
//! tokens (words and numerals) and the length of an application (words
//! and numerals written one after another). An application nests the term
//! once per argument, as a bracket does, so a long one could overflow the
//! checker's stack; [`ProfileLimits`] bounds all four, each with a ceiling.
//! [`screen_statement`] screens a proposition given on its own, as the
//! checker is given the statement a theorem must state.
//!
//! [`screen`] is used twice: by [`super::emit`] on every file it writes
//! (so an emitted file passes by construction), and by the checker of
//! `legalis-formal` on every file it is given.
//!
//! ```
//! use legalis_core::formal::lean::{screen, ProfileLimits, ProfileViolation};
//!
//! let limits = ProfileLimits::default();
//! assert!(screen("theorem t : True := True.intro\n", &limits).is_ok());
//! assert!(matches!(
//!     screen("theorem t : True := by trivial\n", &limits),
//!     Err(ProfileViolation::ForbiddenWord { .. })
//! ));
//! ```

/// The namespace Legalis keeps for the lemmas it builds as kernel terms.
pub const RESERVED_NAMESPACE: &str = "Legalis.Core";

/// The lemmas of [`RESERVED_NAMESPACE`] that a proof may use. They are
/// built as kernel terms and checked by the kernel by `legalis-formal`; for
/// Lean 4 they are defined in [`super::LEAN4_SUPPORT`].
pub const CORE_LEMMAS: [&str; 2] = [
    "Legalis.Core.ne_true_of_eq_false",
    "Legalis.Core.ne_false_of_eq_true",
];

/// The built-in operations of the profile. They are the only names of the
/// form `Nat.*` a source may use; no name of the form `String.*` or
/// `Char*` is allowed.
pub const PROFILE_BUILTINS: [&str; 3] = ["Nat.ble", "Nat.beq", "Nat.blt"];

/// The largest numeral of the profile (`2^64 - 1`). OxiLean refuses larger
/// numerals with a parse error that silently drops the declaration.
pub const MAX_NUMERAL: u64 = u64::MAX;

/// The default largest source, in bytes (4 MiB).
pub const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;

/// The default deepest bracket nesting (`(` and `⟨`).
pub const MAX_NESTING: usize = 256;

/// The default most operators of one declaration: every `∧ ∨ → ↔ ¬ ∃ ∀`,
/// every `,`, every `(` and `⟨` (so every binder) and every `fun`.
pub const MAX_OPERATORS_PER_DECLARATION: usize = 256;

/// The deepest chain of definitions that refer to definitions. OxiLean
/// checked chains of 20; the projections `.1` / `.2` work at that depth.
pub const MAX_DEFINITION_CHAIN: usize = 20;

/// The most parts of a dotted name (`Legalis.Spec.s_aid.applies` has
/// four). A projection `.1` / `.2` is not a part of a name: each one counts
/// as an operator, since each nests the term once more.
pub const MAX_NAME_PARTS: usize = 16;

/// Upper limit for [`ProfileLimits::with_nesting`]. Above it, a term can
/// overflow even the large stack of the checker's worker thread, and a
/// stack overflow ends the whole process.
pub const NESTING_CEILING: usize = 1024;

/// Upper limit for [`ProfileLimits::with_operators`], for the same reason.
pub const OPERATORS_CEILING: usize = 4096;

/// The most term tokens (words and numerals) one declaration may have per
/// operator it is allowed ([`ProfileLimits::max_tokens`] is this many times
/// [`ProfileLimits::max_operators`], plus [`TOKEN_SLACK`], at most
/// [`TOKENS_CEILING`]). Measured on the about 7,000 sources the tests of
/// the emitter, the proof generator and the checker write (0.1.7): beyond
/// the slack, one declaration had at most 1.7 tokens per allowed operator,
/// and no application was longer than the operator limit.
pub const TOKENS_PER_OPERATOR: usize = 8;

/// Tokens every declaration may have beyond [`TOKENS_PER_OPERATOR`] per
/// operator (its keyword, name and type).
pub const TOKEN_SLACK: usize = 64;

/// Upper limit of [`ProfileLimits::max_tokens`]. A run of juxtaposed words
/// is an application nested once per word, and its elaboration is
/// quadratic in its length; above this the checker's worker could overflow
/// its stack or run for minutes.
pub const TOKENS_CEILING: usize = 16_384;

/// The longest application (words and numerals written one after another
/// with nothing but spaces, line breaks or comments between them) one
/// declaration may contain beyond [`ProfileLimits::max_operators`]. An
/// honest application has one argument per binder of the definition it
/// applies, and every binder is an operator of that definition, so it is
/// never longer than the operator limit plus its head.
pub const APPLICATION_SLACK: usize = 8;

/// Words that may not occur outside comments, as a whole word or as one
/// part of a dotted name.
pub const FORBIDDEN_WORDS: &[&str] = &[
    // Admitting a goal or adding a constant without a proof.
    "sorry",
    "sorryAx",
    "admit",
    "axiom",
    "axioms",
    "opaque",
    "unsafe",
    "partial",
    "noncomputable",
    "implemented_by",
    "extern",
    // Tactics and decision procedures.
    "by",
    "decide",
    "native_decide",
    "calc",
    "do",
    "fun_prop",
    // Commands that change how the rest of the file is read.
    "macro",
    "macro_rules",
    "syntax",
    "elab",
    "notation",
    "infix",
    "infixl",
    "infixr",
    "prefix",
    "postfix",
    "set_option",
    "import",
    "open",
    "export",
    "variable",
    "universe",
    "section",
    "omit",
    "include",
    "attribute",
    "deriving",
    "mutual",
    "local",
    "scoped",
    "private",
    "protected",
    "alias",
    "lemma",
    "abbrev",
    "example",
    "instance",
    "class",
    "structure",
    "inductive",
    "where",
    "termination_by",
    "decreasing_by",
    // Case analysis the profile does not use.
    "match",
    "nomatch",
    "with",
    "if",
    "then",
    "else",
    "rec",
    "recOn",
    "casesOn",
    "brecOn",
    "binductionOn",
    "below",
    "ibelow",
    "noConfusion",
    "noConfusionType",
    // Axioms of the prelude a proof of the profile never needs.
    "Classical",
    "propext",
    "Quot",
    // A name written from the root escapes the namespace it is in.
    "_root_",
];

/// The size limits of a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProfileLimits {
    max_source_bytes: usize,
    max_nesting: usize,
    max_operators: usize,
}

impl Default for ProfileLimits {
    fn default() -> Self {
        Self {
            max_source_bytes: MAX_SOURCE_BYTES,
            max_nesting: MAX_NESTING,
            max_operators: MAX_OPERATORS_PER_DECLARATION,
        }
    }
}

impl ProfileLimits {
    /// The largest source in bytes.
    #[must_use]
    pub fn max_source_bytes(&self) -> usize {
        self.max_source_bytes
    }

    /// The deepest bracket nesting.
    #[must_use]
    pub fn max_nesting(&self) -> usize {
        self.max_nesting
    }

    /// The most operators of one declaration.
    #[must_use]
    pub fn max_operators(&self) -> usize {
        self.max_operators
    }

    /// The same limits with another source size (at most
    /// [`MAX_SOURCE_BYTES`]).
    #[must_use]
    pub fn with_source_bytes(mut self, bytes: usize) -> Self {
        self.max_source_bytes = bytes.min(MAX_SOURCE_BYTES);
        self
    }

    /// The most term tokens (words and numerals) of one declaration:
    /// [`TOKENS_PER_OPERATOR`] per allowed operator plus [`TOKEN_SLACK`], at
    /// most [`TOKENS_CEILING`].
    #[must_use]
    pub fn max_tokens(&self) -> usize {
        self.max_operators
            .saturating_mul(TOKENS_PER_OPERATOR)
            .saturating_add(TOKEN_SLACK)
            .min(TOKENS_CEILING)
    }

    /// The longest run of juxtaposed words and numerals (an application):
    /// the operator limit plus [`APPLICATION_SLACK`].
    #[must_use]
    pub fn max_application(&self) -> usize {
        self.max_operators.saturating_add(APPLICATION_SLACK)
    }

    /// The same limits with another nesting depth (at most
    /// [`NESTING_CEILING`]).
    #[must_use]
    pub fn with_nesting(mut self, depth: usize) -> Self {
        self.max_nesting = depth.min(NESTING_CEILING);
        self
    }

    /// The same limits with another operator count (at most
    /// [`OPERATORS_CEILING`]).
    #[must_use]
    pub fn with_operators(mut self, operators: usize) -> Self {
        self.max_operators = operators.min(OPERATORS_CEILING);
        self
    }
}

/// Why a source is outside the profile. Lines are counted from 1.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProfileViolation {
    /// The source is larger than the limit.
    #[error("the source has {bytes} bytes; the profile allows {limit}")]
    TooLarge {
        /// Its size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// The source starts with a byte-order mark.
    #[error("the source starts with a byte-order mark")]
    ByteOrderMark,
    /// A tab character (Lean refuses tabs).
    #[error("tab character at line {line}")]
    Tab {
        /// The line.
        line: usize,
    },
    /// A character the profile does not use.
    #[error("character {character:?} at line {line} is outside the profile")]
    ForbiddenCharacter {
        /// The character.
        character: char,
        /// The line.
        line: usize,
    },
    /// A forbidden word.
    #[error("forbidden word `{word}` at line {line}")]
    ForbiddenWord {
        /// The word (one part of a dotted name).
        word: String,
        /// The line.
        line: usize,
    },
    /// A built-in operation outside [`PROFILE_BUILTINS`].
    #[error("built-in `{name}` at line {line} is outside the profile")]
    ForbiddenBuiltin {
        /// The name.
        name: String,
        /// The line.
        line: usize,
    },
    /// A name in [`RESERVED_NAMESPACE`] other than [`CORE_LEMMAS`].
    #[error("name `{name}` at line {line} is in the reserved namespace {RESERVED_NAMESPACE}")]
    ReservedName {
        /// The name.
        name: String,
        /// The line.
        line: usize,
    },
    /// A numeral of `2^64` or more.
    #[error("numeral at line {line} is not below 2^64")]
    NumeralTooLarge {
        /// The line.
        line: usize,
    },
    /// A malformed word (a name part that starts with a digit or is empty).
    #[error("malformed name `{word}` at line {line}")]
    MalformedName {
        /// The word.
        word: String,
        /// The line.
        line: usize,
    },
    /// Brackets nested deeper than the limit.
    #[error("brackets nested deeper than {limit} at line {line}")]
    NestingTooDeep {
        /// The line.
        line: usize,
        /// The limit.
        limit: usize,
    },
    /// A closing bracket without an opening one.
    #[error("unbalanced bracket at line {line}")]
    Unbalanced {
        /// The line.
        line: usize,
    },
    /// One declaration has more operators than the limit.
    #[error("the declaration around line {line} has more than {limit} operators")]
    TooManyOperators {
        /// The line where the limit was passed.
        line: usize,
        /// The limit.
        limit: usize,
    },
    /// One declaration has more term tokens (words and numerals) than the
    /// limit.
    #[error("the declaration around line {line} has more than {limit} words and numerals")]
    TooManyTokens {
        /// The line where the limit was passed.
        line: usize,
        /// The limit.
        limit: usize,
    },
    /// Words and numerals written one after another (an application) for
    /// longer than the limit.
    #[error("an application around line {line} is longer than {limit} words and numerals")]
    ApplicationTooLong {
        /// The line where the limit was passed.
        line: usize,
        /// The limit.
        limit: usize,
    },
    /// A statement given on its own contains what only a whole file may:
    /// a comment, a command keyword or `:=`. Statements are written into
    /// the checker's reference text, so such text could declare or hide
    /// other declarations there.
    #[error("the statement contains {what} at line {line}; a statement is one proposition")]
    NotAStatement {
        /// What was found.
        what: String,
        /// The line.
        line: usize,
    },
    /// A block comment without its end.
    #[error("block comment from line {line} is not closed")]
    UnterminatedComment {
        /// The line where it starts.
        line: usize,
    },
}

/// What [`screen`] measured on an accepted source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ScreenReport {
    /// The number of `def` and `theorem` keywords.
    pub declarations: usize,
    /// The deepest bracket nesting.
    pub max_nesting: usize,
    /// The most operators of one declaration.
    pub max_operators: usize,
    /// The most term tokens (words and numerals) of one declaration.
    pub max_tokens: usize,
    /// The longest application (run of juxtaposed words and numerals).
    pub max_application: usize,
}

fn is_word_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '\'' || c == '.'
}

/// Checks one word (a name, possibly dotted, or a projection such as
/// `h.1.2`).
pub(crate) fn check_word(word: &str, line: usize) -> Result<(), ProfileViolation> {
    let parts: Vec<&str> = word.split('.').collect();
    let named = parts
        .iter()
        .filter(|p| !p.bytes().all(|b| b.is_ascii_digit()))
        .count();
    if named > MAX_NAME_PARTS {
        return Err(ProfileViolation::MalformedName {
            word: word.chars().take(64).collect(),
            line,
        });
    }
    for (i, part) in parts.iter().enumerate() {
        let projection = i > 0 && !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let name = part.chars().next().is_some_and(is_word_start);
        if !(projection || name) {
            return Err(ProfileViolation::MalformedName {
                word: word.to_string(),
                line,
            });
        }
        if FORBIDDEN_WORDS.contains(part) {
            return Err(ProfileViolation::ForbiddenWord {
                word: (*part).to_string(),
                line,
            });
        }
    }
    let builtin = |prefix: &str| word == prefix || word.starts_with(&format!("{prefix}."));
    if (builtin("Nat") && word != "Nat" && !PROFILE_BUILTINS.contains(&word))
        || builtin("String")
        || word.starts_with("Char")
    {
        return Err(ProfileViolation::ForbiddenBuiltin {
            name: word.to_string(),
            line,
        });
    }
    if builtin(RESERVED_NAMESPACE) && !CORE_LEMMAS.contains(&word) {
        return Err(ProfileViolation::ReservedName {
            name: word.to_string(),
            line,
        });
    }
    Ok(())
}

/// Screens `source` against the Core profile.
///
/// Comments (`-- ...` to the end of the line, and `/- ... -/` nested, doc
/// comments included) may contain any text except a tab; everything else
/// must be in the whitelist described in the module documentation.
///
/// # Errors
///
/// The first [`ProfileViolation`] found, in source order.
pub fn screen(source: &str, limits: &ProfileLimits) -> Result<ScreenReport, ProfileViolation> {
    screen_with(source, limits, false)
}

/// Screens one proposition given on its own, as a checker is given the
/// statement a theorem must state: every rule of [`screen`], and besides
/// no comment, no `:=` and none of the words `def`, `theorem`,
/// `namespace` and `end`, and balanced brackets. Such a statement cannot
/// end the declaration it is written into, nor start or hide another.
///
/// ```
/// use legalis_core::formal::lean::{screen_statement, ProfileLimits, ProfileViolation};
///
/// let limits = ProfileLimits::default();
/// assert!(screen_statement("∃ n : Nat, (Nat.blt 64 n = true)", &limits).is_ok());
/// assert!(matches!(
///     screen_statement("True\ndef legalis_statement_1 : Prop :=\n  True", &limits),
///     Err(ProfileViolation::NotAStatement { .. })
/// ));
/// assert!(screen_statement("True /- hidden -/", &limits).is_err());
/// ```
///
/// # Errors
///
/// The first [`ProfileViolation`] found, in source order.
pub fn screen_statement(
    statement: &str,
    limits: &ProfileLimits,
) -> Result<ScreenReport, ProfileViolation> {
    screen_with(statement, limits, true)
}

#[allow(clippy::too_many_lines)]
fn screen_with(
    source: &str,
    limits: &ProfileLimits,
    statement: bool,
) -> Result<ScreenReport, ProfileViolation> {
    if source.len() > limits.max_source_bytes {
        return Err(ProfileViolation::TooLarge {
            bytes: source.len(),
            limit: limits.max_source_bytes,
        });
    }
    if source.starts_with('\u{feff}') {
        return Err(ProfileViolation::ByteOrderMark);
    }
    let chars: Vec<char> = source.chars().collect();
    let at = |i: usize| chars.get(i).copied();
    let mut report = ScreenReport::default();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut depth = 0usize;
    let mut operators = 0usize;
    let mut tokens = 0usize;
    let mut application = 0usize;
    let not_a_statement = |what: &str, line: usize| ProfileViolation::NotAStatement {
        what: what.to_string(),
        line,
    };
    // One more word or numeral: of the declaration, and of the current run
    // of juxtaposed ones.
    let term =
        |tokens: &mut usize, application: &mut usize, report: &mut ScreenReport, line: usize| {
            *tokens += 1;
            *application += 1;
            report.max_tokens = report.max_tokens.max(*tokens);
            report.max_application = report.max_application.max(*application);
            if *tokens > limits.max_tokens() {
                Err(ProfileViolation::TooManyTokens {
                    line,
                    limit: limits.max_tokens(),
                })
            } else if *application > limits.max_application() {
                Err(ProfileViolation::ApplicationTooLong {
                    line,
                    limit: limits.max_application(),
                })
            } else {
                Ok(())
            }
        };
    let bump = |operators: &mut usize, report: &mut ScreenReport, line: usize| {
        *operators += 1;
        report.max_operators = report.max_operators.max(*operators);
        if *operators > limits.max_operators {
            Err(ProfileViolation::TooManyOperators {
                line,
                limit: limits.max_operators,
            })
        } else {
            Ok(())
        }
    };
    while let Some(c) = at(i) {
        match c {
            '\n' => {
                line += 1;
                i += 1;
            }
            ' ' | '\r' => i += 1,
            '\t' => return Err(ProfileViolation::Tab { line }),
            '-' if statement && at(i + 1) == Some('-') => {
                return Err(not_a_statement("a comment", line));
            }
            '/' if statement && at(i + 1) == Some('-') => {
                return Err(not_a_statement("a comment", line));
            }
            ':' if statement && at(i + 1) == Some('=') => {
                return Err(not_a_statement("`:=`", line));
            }
            '-' if at(i + 1) == Some('-') => {
                while let Some(d) = at(i) {
                    if d == '\n' {
                        break;
                    }
                    if d == '\t' {
                        return Err(ProfileViolation::Tab { line });
                    }
                    i += 1;
                }
            }
            '/' if at(i + 1) == Some('-') => {
                let start = line;
                let mut level = 0usize;
                loop {
                    match (at(i), at(i + 1)) {
                        (None, _) => {
                            return Err(ProfileViolation::UnterminatedComment { line: start });
                        }
                        (Some('/'), Some('-')) => {
                            level += 1;
                            i += 2;
                        }
                        (Some('-'), Some('/')) => {
                            level = level.saturating_sub(1);
                            i += 2;
                            if level == 0 {
                                break;
                            }
                        }
                        (Some('\t'), _) => return Err(ProfileViolation::Tab { line }),
                        (Some(d), _) => {
                            if d == '\n' {
                                line += 1;
                            }
                            i += 1;
                        }
                    }
                }
            }
            '(' | '⟨' => {
                application = 0;
                bump(&mut operators, &mut report, line)?;
                depth += 1;
                report.max_nesting = report.max_nesting.max(depth);
                if depth > limits.max_nesting {
                    return Err(ProfileViolation::NestingTooDeep {
                        line,
                        limit: limits.max_nesting,
                    });
                }
                i += 1;
            }
            ')' | '⟩' => {
                application = 0;
                depth = depth
                    .checked_sub(1)
                    .ok_or(ProfileViolation::Unbalanced { line })?;
                i += 1;
            }
            '∧' | '∨' | '→' | '↔' | '¬' | '∃' | '∀' | ',' => {
                application = 0;
                bump(&mut operators, &mut report, line)?;
                i += 1;
            }
            ':' | '=' | '>' => {
                application = 0;
                i += 1;
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while at(i).is_some_and(|d| d.is_ascii_digit()) {
                    i += 1;
                }
                let digits: String = chars[start..i].iter().collect();
                if digits.parse::<u64>().is_err() {
                    return Err(ProfileViolation::NumeralTooLarge { line });
                }
                if at(i).is_some_and(is_word_char) {
                    return Err(ProfileViolation::MalformedName { word: digits, line });
                }
                term(&mut tokens, &mut application, &mut report, line)?;
            }
            c if is_word_start(c) => {
                let start = i;
                while at(i).is_some_and(is_word_char) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                check_word(&word, line)?;
                term(&mut tokens, &mut application, &mut report, line)?;
                // Each projection nests the term once more.
                for part in word.split('.').skip(1) {
                    if part.bytes().all(|b| b.is_ascii_digit()) {
                        bump(&mut operators, &mut report, line)?;
                    }
                }
                match word.as_str() {
                    "def" | "theorem" | "namespace" | "end" if statement => {
                        return Err(not_a_statement(&format!("the word `{word}`"), line));
                    }
                    "def" | "theorem" => {
                        operators = 0;
                        tokens = 0;
                        application = 0;
                        report.declarations += 1;
                    }
                    "fun" => bump(&mut operators, &mut report, line)?,
                    _ => {}
                }
            }
            other => {
                return Err(ProfileViolation::ForbiddenCharacter {
                    character: other,
                    line,
                });
            }
        }
    }
    if depth != 0 {
        return Err(ProfileViolation::Unbalanced { line });
    }
    Ok(report)
}
