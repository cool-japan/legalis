//! The acceptance rule, on the thread that owns the engine.
//!
//! Nothing of OxiLean leaves this module: its environments, terms and
//! reports are not `Send`, and the answer is turned into owned data
//! ([`CheckReport`]) before the function returns.

use std::collections::{BTreeMap, BTreeSet};

use oxilean_elab::frontend::{
    CommandKind, DeclStatus, FileElab, FrontendOptions, Severity, elaborate_source,
    prelude_environment,
};
use oxilean_kernel::{Environment, Expr, Name, transitive_axiom_deps};

use super::lemmas;
use super::report::{
    CheckError, CheckReport, DeclarationKind, Diagnostic, Expected, FileProblem, Outcome, Refusal,
    Undecided, Verdict,
};
use legalis_core::formal::lean::PROFILE_BUILTINS;

/// The budgets armed on the worker thread for each elaboration.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Budget {
    pub(crate) deadline: std::time::Duration,
    pub(crate) fuel: u64,
}

/// Disarms the kernel's thread-local deadline and fuel when dropped, so a
/// budget never outlives the elaboration it was armed for.
struct Armed;

impl Armed {
    fn arm(budget: Budget) -> Self {
        oxilean_kernel::deadline::set_deadline(Some(budget.deadline));
        oxilean_kernel::fuel::set_budget(Some(budget.fuel));
        Self
    }

    fn exhausted(&self) -> bool {
        oxilean_kernel::deadline::was_expired() || oxilean_kernel::fuel::is_exhausted()
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        oxilean_kernel::deadline::set_deadline(None);
        oxilean_kernel::fuel::set_budget(None);
    }
}

/// The prelude with the Core lemmas, checked by the kernel.
pub(crate) struct Base {
    env: Environment,
    /// The axioms a proof may rest on: the prelude's axioms minus
    /// `sorryAx`, and of those only the built-in operations of the profile.
    /// The prelude also has `Classical.choice`, `propext`, `Nat.add`,
    /// `String.*` and others as axioms; no proof of the profile needs one.
    pub(crate) allowed: BTreeSet<String>,
    /// Every constant name of the base: none may be declared again.
    reserved: BTreeSet<String>,
}

pub(crate) fn base() -> Result<Base, CheckError> {
    let mut env = prelude_environment().map_err(CheckError::Environment)?;
    lemmas::install(&mut env)
        .map_err(|e| CheckError::Environment(format!("{}: {}", e.lemma, e.detail)))?;
    let allowed = env
        .constant_infos()
        .filter(|(_, ci)| ci.is_axiom())
        .map(|(n, _)| n.to_string())
        .filter(|n| n != "sorryAx" && PROFILE_BUILTINS.contains(&n.as_str()))
        .collect();
    let reserved = env.constant_names().map(ToString::to_string).collect();
    Ok(Base {
        env,
        allowed,
        reserved,
    })
}

fn options() -> FrontendOptions {
    let mut fo = FrontendOptions::default();
    fo.info_tree = false;
    fo.trace_tactics = false;
    fo.timing = false;
    fo
}

fn is_reserved(name: &str, reserved: &BTreeSet<String>) -> bool {
    let core = legalis_core::formal::lean::RESERVED_NAMESPACE;
    reserved.contains(name) || name == core || name.starts_with(&format!("{core}."))
}

/// The axioms of the closure of `name`.
fn axioms_of(name: &Name, env: &Environment) -> Vec<String> {
    let mut out: Vec<String> = transitive_axiom_deps(&Expr::Const(name.clone(), vec![]), env)
        .into_iter()
        .filter(|n| env.find(n).is_some_and(|ci| ci.is_axiom()))
        .map(|n| n.to_string())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn status_text(status: &DeclStatus) -> Option<String> {
    match status {
        DeclStatus::Checked => None,
        DeclStatus::Admitted(r) => Some(format!("admitted ({r:?})")),
        DeclStatus::Elaborated => Some("elaborated without a kernel check".to_string()),
        DeclStatus::ElabError => Some("elaboration error".to_string()),
        DeclStatus::Unsupported => Some("unsupported by OxiLean".to_string()),
        DeclStatus::KernelError => Some("kernel error".to_string()),
        DeclStatus::NoDeclaration => Some("no declaration".to_string()),
        DeclStatus::NotReached => Some("not reached".to_string()),
        // `DeclStatus` is #[non_exhaustive]: an unknown status is never a
        // proof.
        #[allow(unreachable_patterns)]
        other => Some(format!("unknown status {other:?}")),
    }
}

fn diagnostics(file: &FileElab) -> Vec<Diagnostic> {
    file.diagnostics
        .iter()
        .filter(|g| g.severity != Severity::Information)
        .map(|g| Diagnostic {
            severity: if g.severity == Severity::Error {
                "error"
            } else {
                "warning"
            }
            .to_string(),
            stage: g.cause.stage().to_string(),
            message: g.message.clone(),
            line: g.range.start.line.saturating_add(1),
            column: g.range.start.character.saturating_add(1),
        })
        .collect()
}

/// The reference text: the expected definitions, then one definition per
/// expected statement.
pub(crate) fn reference_text(expected: &Expected) -> String {
    let mut text = expected.definitions_source.clone();
    text.push_str(&format!("\nnamespace {}\n\n", expected.namespace));
    for (i, t) in expected.theorems.iter().enumerate() {
        text.push_str(&format!(
            "def legalis_statement_{i} : Prop :=\n  {}\n\n",
            t.statement
        ));
    }
    text.push_str(&format!("end {}\n", expected.namespace));
    text
}

/// The kernel terms the source must reproduce: per definition its type and
/// value, per theorem the proposition it must state.
struct Reference {
    definitions: BTreeMap<String, (Expr, Option<Expr>)>,
    statements: BTreeMap<String, Expr>,
}

fn reference(
    expected: &Expected,
    budget: Budget,
) -> Result<Result<Reference, Undecided>, CheckError> {
    let Base { mut env, .. } = base()?;
    let text = reference_text(expected);
    let armed = Armed::arm(budget);
    let file = elaborate_source(&text, &mut env, &options());
    let exhausted = armed.exhausted();
    drop(armed);
    let fail = |what: String| CheckError::Reference(what);
    if let Some(d) = file
        .diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error || d.cause.stage() == "parse")
    {
        if exhausted {
            return Ok(Err(Undecided::Budget));
        }
        return Err(fail(format!(
            "line {}: {}",
            d.range.start.line.saturating_add(1),
            d.message
        )));
    }
    let mut definitions = BTreeMap::new();
    let mut statements = BTreeMap::new();
    // The reference declares the definitions, then statement i as the
    // i-th declaration after them, named exactly `legalis_statement_{i}`;
    // anything else means the expected text was not what it seems.
    let declared = expected.definitions.len() + expected.theorems.len();
    if file.decls.len() != declared {
        return Err(fail(format!(
            "the reference declares {} names; {declared} were expected",
            file.decls.len()
        )));
    }
    let statement_prefix = format!("{}.legalis_statement_", expected.namespace);
    for (position, d) in file.decls.iter().enumerate() {
        if d.status != DeclStatus::Checked || d.kind != CommandKind::Definition {
            if exhausted {
                return Ok(Err(Undecided::Budget));
            }
            return Err(fail(format!(
                "{} is not a checked definition ({:?})",
                d.name.clone().unwrap_or_default(),
                d.status
            )));
        }
        let Some(name) = &d.kernel_name else {
            return Err(fail("an unnamed declaration".to_string()));
        };
        let Some(ci) = env.find(name) else {
            return Err(fail(format!("{name} is not in the environment")));
        };
        let text = name.to_string();
        match position.checked_sub(expected.definitions.len()) {
            Some(i) => {
                if text != format!("{statement_prefix}{i}") {
                    return Err(fail(format!(
                        "declaration {position} of the reference is {text}, not statement {i}"
                    )));
                }
                let value = ci
                    .value()
                    .cloned()
                    .ok_or_else(|| fail(format!("statement {i} has no value")))?;
                let theorem = expected
                    .theorems
                    .get(i)
                    .ok_or_else(|| fail(format!("unexpected reference declaration {text}")))?;
                statements.insert(theorem.name.clone(), value);
            }
            None => {
                if text.starts_with(&statement_prefix) {
                    return Err(fail(format!(
                        "a statement {text} among the definitions of the reference"
                    )));
                }
                definitions.insert(text, (ci.ty().clone(), ci.value().cloned()));
            }
        }
    }
    for name in &expected.definitions {
        if !definitions.contains_key(name) {
            return Err(fail(format!("the module does not define {name}")));
        }
    }
    if definitions.len() != expected.definitions.len()
        || statements.len() != expected.theorems.len()
    {
        return Err(fail(
            "the module defines other names than it lists".to_string(),
        ));
    }
    Ok(Ok(Reference {
        definitions,
        statements,
    }))
}

/// Checks `source` against `expected` on the current thread.
pub(crate) fn check_here(
    source: &str,
    expected: &Expected,
    budget: Budget,
) -> Result<CheckReport, CheckError> {
    let reference = match reference(expected, budget)? {
        Ok(r) => r,
        Err(why) => return Ok(CheckReport::undecided(expected, &why)),
    };
    let Base {
        mut env,
        allowed,
        reserved,
    } = base()?;
    let armed = Armed::arm(budget);
    let file = elaborate_source(source, &mut env, &options());
    let exhausted = armed.exhausted();
    drop(armed);
    let diagnostics = diagnostics(&file);

    // Rules on the whole file.
    let mut problems = Vec::new();
    for d in &diagnostics {
        if d.stage == "parse" {
            problems.push(FileProblem::Parse {
                line: d.line,
                column: d.column,
                message: d.message.clone(),
            });
        }
    }
    let expected_names: BTreeMap<&str, DeclarationKind> = expected.names().collect();
    let mut declared: BTreeSet<String> = BTreeSet::new();
    for d in &file.decls {
        let line = d.range.start.line.saturating_add(1);
        if !matches!(d.kind, CommandKind::Theorem | CommandKind::Definition) {
            problems.push(FileProblem::Command {
                keyword: d.keyword(),
                line,
            });
        }
        let Some(name) = d.kernel_name.as_ref().map(ToString::to_string) else {
            problems.push(FileProblem::Unnamed { line });
            continue;
        };
        if is_reserved(&name, &reserved) {
            problems.push(FileProblem::ReservedName { name: name.clone() });
        } else if !expected_names.contains_key(name.as_str()) {
            problems.push(FileProblem::Unexpected { name: name.clone() });
        }
        if !declared.insert(name.clone()) {
            problems.push(FileProblem::Duplicate { name });
        }
    }
    // The prelude and the Core lemmas must be what they were: the same
    // constants with the same types and values, and nothing else that
    // prints as one of their names.
    let pristine = base()?;
    for (n, ci) in pristine.env.constant_infos() {
        let same = env.find(n).is_some_and(|now| {
            now.ty() == ci.ty() && now.is_axiom() == ci.is_axiom() && now.value() == ci.value()
        });
        if !same {
            problems.push(FileProblem::PreludeChanged {
                name: n.to_string(),
            });
        }
    }
    let printed_reserved = env
        .constant_names()
        .filter(|n| pristine.reserved.contains(&n.to_string()))
        .count();
    if printed_reserved != pristine.reserved.len() {
        problems.push(FileProblem::PreludeChanged {
            name: "a constant that prints as a prelude name".to_string(),
        });
    }

    // Rules on each expected declaration.
    let mut outcomes = Vec::new();
    for (name, kind) in expected.names() {
        let decl = file.decls.iter().find(|d| {
            d.kernel_name
                .as_ref()
                .is_some_and(|n| n.to_string() == name)
        });
        let in_env = decl
            .and_then(|d| d.kernel_name.as_ref())
            .and_then(|n| env.find(n).map(|ci| (n, ci)));
        let axioms = in_env.map(|(n, _)| axioms_of(n, &env)).unwrap_or_default();
        let verdict = if !problems.is_empty() {
            Verdict::NotProved(Refusal::File)
        } else if let Some(d) = decl {
            if let Some(status) = status_text(&d.status) {
                if exhausted {
                    Verdict::Unknown(Undecided::Budget)
                } else {
                    Verdict::NotProved(Refusal::Status(status))
                }
            } else if let Some((_, ci)) = in_env {
                let declared_kind = match d.kind {
                    CommandKind::Theorem => Some(DeclarationKind::Theorem),
                    CommandKind::Definition => Some(DeclarationKind::Definition),
                    _ => None,
                };
                let bad: Vec<String> = axioms
                    .iter()
                    .filter(|a| !allowed.contains(*a))
                    .cloned()
                    .collect();
                if declared_kind != Some(kind) {
                    Verdict::NotProved(Refusal::KindMismatch)
                } else if !bad.is_empty() {
                    Verdict::NotProved(Refusal::Axioms(bad))
                } else {
                    match kind {
                        DeclarationKind::Definition => {
                            let same =
                                reference.definitions.get(name).is_some_and(|(ty, value)| {
                                    ci.ty() == ty && ci.value() == value.as_ref()
                                });
                            if same {
                                Verdict::Accepted
                            } else {
                                Verdict::NotProved(Refusal::DefinitionMismatch)
                            }
                        }
                        DeclarationKind::Theorem => {
                            let same = reference
                                .statements
                                .get(name)
                                .is_some_and(|statement| ci.ty() == statement);
                            if same {
                                Verdict::Proved
                            } else {
                                Verdict::NotProved(Refusal::StatementMismatch)
                            }
                        }
                    }
                }
            } else {
                Verdict::NotProved(Refusal::NotInEnvironment)
            }
        } else {
            Verdict::NotProved(Refusal::Missing)
        };
        outcomes.push(Outcome {
            name: name.to_string(),
            kind,
            verdict,
            axioms,
        });
    }
    // Nothing counts until the checked set is the expected set.
    let failed: Vec<String> = outcomes
        .iter()
        .filter(|o| !matches!(o.verdict, Verdict::Proved | Verdict::Accepted))
        .map(|o| o.name.clone())
        .collect();
    if !failed.is_empty() {
        for o in &mut outcomes {
            if matches!(o.verdict, Verdict::Proved | Verdict::Accepted) {
                o.verdict = Verdict::NotProved(Refusal::Incomplete(failed.clone()));
            }
        }
    }
    Ok(CheckReport {
        outcomes,
        problems,
        diagnostics,
        budget_exhausted: exhausted,
    })
}
