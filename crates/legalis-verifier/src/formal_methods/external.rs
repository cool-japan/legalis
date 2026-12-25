//! Validation of Coq, Isabelle/HOL, ACL2 and PVS proofs by running the
//! prover.
//!
//! A proof is validated against its statute, never on its own: the part of
//! the file that states what is proved (header, definitions, statement) is
//! written again from the statute ([`super::targets::generate`]) and must
//! be the beginning of the proof's text; only the rest (the proof itself)
//! is taken from the proof, screened, and checked by the prover. An exit
//! status of zero is not enough: each prover must also show that the
//! theorem rests on no unfinished proof.
//!
//! | Prover | The body may not contain | Evidence required besides exit status 0 |
//! |---|---|---|
//! | Coq | `Admitted`, `admit`, `Axiom`, `Parameter`, `Variable`, `Hypothesis`, `Conjecture`, `Abort`, undo and module commands, printing commands, `Set` / `Unset`, a string | `Print Assumptions <theorem>.` (appended by Legalis) answers `Closed under the global context` |
//! | Isabelle/HOL | `sorry`, `oops`, `axiomatization`, `quick_and_dirty`, any `ML` or setup command, `end` | an `ML` block appended by Legalis that prints a marker only when `Thm_Deps.all_oracles` of the theorem is empty (no `sorry`, no other oracle) |
//! | ACL2 | `skip-proofs`, `defaxiom`, `ld-skip-proofsp`, trust tags, `include-book`, `encapsulate`, `defstub`, `local`, `:by` and `:clause-processor` hints, undo and printing commands | the event summary `( DEFTHM <THEOREM> ...)` and no `FAILED` |
//! | PVS | anything but `%` comments | a line naming the theorem with `proved - complete` (the summary of `proveit`) |
//!
//! The prover is run through a [`ProverCommand`] the caller configures
//! (nothing is looked up on its own); the file is named after the
//! module / theory ([`super::reading::module_name`]), which Isabelle and PVS
//! require to match the theory name.

use super::reading::obligation;
use super::targets::{Generated, Target, acl2_name, generate};
use super::{FormalProof, ProofSystem, ProofValidationResult};
use crate::error::VerifierError;
use crate::prover::ProverCommand;
use legalis_core::Statute;
use std::time::Duration;

/// The most characters of prover output quoted in an error.
const QUOTED_OUTPUT: usize = 2000;

fn invalid(errors: Vec<String>, warnings: Vec<String>, millis: u64) -> ProofValidationResult {
    ProofValidationResult {
        valid: false,
        errors,
        warnings,
        validation_time_ms: millis,
    }
}

/// The identifier-like words of `text` (letters, digits, `_`, `'`, `-`,
/// `!`, `$` for ACL2 names).
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || "_'-!$".contains(c)))
        .filter(|w| !w.is_empty())
}

fn coq_words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\''))
        .filter(|w| !w.is_empty())
}

const COQ_FORBIDDEN: &[&str] = &[
    "Admitted",
    "admit",
    "Abort",
    "Axiom",
    "Axioms",
    "Parameter",
    "Parameters",
    "Variable",
    "Variables",
    "Hypothesis",
    "Hypotheses",
    "Conjecture",
    "Context",
    "Reset",
    "Back",
    "BackTo",
    "Undo",
    "Restart",
    "Module",
    "Section",
    "End",
    "Require",
    "Import",
    "Export",
    "Load",
    "Declare",
    "Print",
    "Show",
    "idtac",
    "Fail",
    "Succeed",
    "Set",
    "Unset",
    "Local",
    "Global",
    "Extract",
    "Drop",
    "Redirect",
    "Timeout",
    "Opaque",
    "Transparent",
    "Unshelve",
    "give_up",
];

const ISABELLE_FORBIDDEN: &[&str] = &[
    "sorry",
    "oops",
    "axiomatization",
    "axioms",
    "quick_and_dirty",
    "end",
    "theory",
    "setup",
    "local_setup",
    "method_setup",
    "attribute_setup",
    "simproc_setup",
    "oracle",
    "declaration",
    "syntax_declaration",
    "parse_translation",
    "print_translation",
    "writeln",
    "skip_proof",
    "unfolding_skip",
];

const ACL2_FORBIDDEN: &[&str] = &[
    "skip-proofs",
    "defaxiom",
    "set-ld-skip-proofsp",
    "ld-skip-proofsp",
    "defttag",
    "ttag",
    "include-book",
    "encapsulate",
    "partial-encapsulate",
    "defstub",
    "defchoose",
    "local",
    "in-package",
    "ubt",
    "ubt!",
    "ubu",
    "ubu!",
    "u",
    "cw",
    "fmt",
    "fms",
    "fmx",
    "fmt1",
    "value-triple",
    "make-event",
    "er",
    "observation",
    "progn",
    "progn!",
    "sys-call",
    "ld",
    "certify-book",
    "set-inhibit-output-lst",
    "set-enforce-redundancy",
    "defattach",
    "defmacro",
    "assign",
    "by",
    "clause-processor",
    "bye",
    "f-put-global",
    "trans-eval",
];

fn quote(text: &str) -> String {
    let mut out: String = text.chars().take(QUOTED_OUTPUT).collect();
    if text.chars().count() > QUOTED_OUTPUT {
        out.push_str(" [...]");
    }
    out
}

/// The body screened for `target`, and the text the prover is given.
fn prepare(target: Target, expected: &Generated, rest: &str) -> Result<String, String> {
    match target {
        Target::Coq => {
            if rest.contains('"') {
                return Err("the proof contains a string literal".to_string());
            }
            if let Some(w) = coq_words(rest).find(|w| COQ_FORBIDDEN.contains(w)) {
                return Err(format!("the proof uses `{w}`"));
            }
            let trimmed = rest.trim();
            if !trimmed.starts_with("Proof.") {
                return Err("the proof does not start with `Proof.`".to_string());
            }
            if !(trimmed.ends_with("Qed.") || trimmed.ends_with("Defined.")) {
                return Err("the proof does not end with `Qed.`".to_string());
            }
            Ok(format!(
                "{}{rest}\nPrint Assumptions {}.\n",
                expected.prefix, expected.theorem
            ))
        }
        Target::Isabelle => {
            let trimmed = rest.trim_end();
            let Some(body) = trimmed.strip_suffix("end") else {
                return Err("the theory does not end with `end`".to_string());
            };
            if body.contains("LEGALIS") {
                return Err("the proof contains the validation marker".to_string());
            }
            if let Some(w) = words(body).find(|w| {
                ISABELLE_FORBIDDEN.contains(w) || w.starts_with("ML") || w.starts_with("SML")
            }) {
                return Err(format!("the proof uses `{w}`"));
            }
            if body.contains("\\<open>") || body.contains('\u{2039}') {
                return Err("the proof contains a cartouche".to_string());
            }
            Ok(format!(
                "{}{body}\nML \\<open>\n  if null (Thm_Deps.all_oracles [@{{thm {t}}}])\n  then writeln \"LEGALIS-CLOSED {t}\"\n  else error \"LEGALIS-OPEN {t}\"\n\\<close>\n\nend\n",
                expected.prefix,
                t = expected.theorem
            ))
        }
        Target::Acl2 => {
            let lower = rest.to_ascii_lowercase();
            if let Some(w) = words(&lower).find(|w| ACL2_FORBIDDEN.contains(w)) {
                return Err(format!("the proof uses `{w}`"));
            }
            if rest.contains('#') || rest.contains('|') {
                return Err("the proof contains a reader macro or a bar symbol".to_string());
            }
            Ok(format!("{}{rest}", expected.prefix))
        }
        Target::Pvs => {
            let trimmed = rest.trim_end();
            let end = format!("END {}", expected.module);
            let Some(body) = trimmed.strip_suffix(end.as_str()) else {
                return Err(format!("the theory does not end with `{end}`"));
            };
            if let Some(line) = body
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with('%'))
            {
                return Err(format!(
                    "a PVS proof is not part of the theory; found {:?}",
                    quote(line)
                ));
            }
            Ok(format!("{}{body}{end}\n", expected.prefix))
        }
    }
}

/// Whether the prover's output shows the theorem proved without an
/// unfinished part.
fn evidence(target: Target, expected: &Generated, output: &str) -> Result<(), String> {
    match target {
        Target::Coq => {
            if output.contains("Closed under the global context") {
                Ok(())
            } else {
                Err(format!(
                    "Print Assumptions does not report {} closed under the global context",
                    expected.theorem
                ))
            }
        }
        Target::Isabelle => {
            if output.contains(&format!("LEGALIS-CLOSED {}", expected.theorem)) {
                Ok(())
            } else {
                Err(format!(
                    "Isabelle does not confirm that {} rests on no oracle",
                    expected.theorem
                ))
            }
        }
        Target::Acl2 => {
            let name = acl2_name(&expected.module).to_ascii_uppercase();
            let form = format!("( DEFTHM {name}-CONSISTENT ...)");
            if output.contains("FAILED") || output.contains("ACL2 Error") {
                Err("ACL2 reports a failed event".to_string())
            } else if output.contains(&form) {
                Ok(())
            } else {
                Err(format!("ACL2 output has no event summary {form}"))
            }
        }
        Target::Pvs => {
            let proved = output
                .lines()
                .any(|l| l.contains(&expected.theorem) && l.contains("proved - complete"));
            if proved {
                Ok(())
            } else {
                Err(format!(
                    "PVS does not report {} as proved - complete",
                    expected.theorem
                ))
            }
        }
    }
}

/// Validates `proof` as a proof of the consistency of `statute` with
/// `command`, under the time limit `timeout`.
///
/// # Errors
///
/// [`VerifierError::NotConfigured`] when no command is configured,
/// [`VerifierError::ProverNotInstalled`], [`VerifierError::Timeout`] and
/// [`VerifierError::Io`] from running it, [`VerifierError::InvalidInput`]
/// when the statute cannot be read formally. A proof that is not valid is
/// not an error: the result says why.
pub(crate) fn validate(
    target: Target,
    system: ProofSystem,
    statute: &Statute,
    proof: &FormalProof,
    command: Option<&ProverCommand>,
    timeout: Duration,
) -> Result<ProofValidationResult, VerifierError> {
    let ob = obligation(statute)?;
    let mut warnings: Vec<String> = ob
        .abstractions
        .iter()
        .map(|a| format!("the statement holds only modulo the abstraction {a}"))
        .collect();
    warnings.extend(
        ob.assumptions
            .iter()
            .map(|a| format!("the statement covers only cases where {a}")),
    );
    if proof.system != system {
        return Ok(invalid(
            vec![format!(
                "a {:?} proof given to the {} validator",
                proof.system,
                target.prover()
            )],
            warnings,
            0,
        ));
    }
    let expected = generate(target, statute, &ob, None)?;
    if proof.metadata.statute_id != statute.id {
        return Ok(invalid(
            vec![format!(
                "the proof is about statute {:?}, not {:?}",
                proof.metadata.statute_id, statute.id
            )],
            warnings,
            0,
        ));
    }
    let Some(rest) = proof.content.strip_prefix(expected.prefix.as_str()) else {
        return Ok(invalid(
            vec![format!(
                "the proof does not state the consistency of statute {:?} as Legalis writes it \
                 (its definitions or its statement differ)",
                statute.id
            )],
            warnings,
            0,
        ));
    };
    if proof.theorem_statement != expected.statement {
        return Ok(invalid(
            vec!["the recorded theorem statement is not the statement of the file".to_string()],
            warnings,
            0,
        ));
    }
    let text = match prepare(target, &expected, rest) {
        Ok(text) => text,
        Err(reason) => return Ok(invalid(vec![reason], warnings, 0)),
    };
    let command = command.ok_or_else(|| {
        VerifierError::not_configured(format!(
            "no {} command is configured (with_prover)",
            target.prover()
        ))
    })?;
    if command.extension() != target.extension() {
        return Err(VerifierError::invalid_input(format!(
            "the {} command writes .{} files; {} needs .{}",
            target.prover(),
            command.extension(),
            target.prover(),
            target.extension()
        )));
    }
    let run = command
        .clone()
        .timeout(timeout)
        .run_on_text(&expected.module, &text)?;
    let millis = u64::try_from(run.elapsed.as_millis()).unwrap_or(u64::MAX);
    let output = format!("{}\n{}", run.stdout, run.stderr);
    let mut errors = Vec::new();
    if !run.success {
        errors.push(format!(
            "{} exited with {:?}: {}",
            target.prover(),
            run.exit_code,
            quote(run.stderr.trim())
        ));
    }
    if run.output_truncated {
        errors.push("the prover's output was cut at the configured bound".to_string());
    }
    if let Err(reason) = evidence(target, &expected, &output) {
        errors.push(reason);
    }
    Ok(ProofValidationResult {
        valid: errors.is_empty(),
        errors,
        warnings,
        validation_time_ms: millis,
    })
}
