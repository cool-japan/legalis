//! The report in plain sentences, for a lawyer.

use std::fmt::Write as _;

use legalis_core::formal::{Statement, Trust, Verdict};

use super::certificate::{CoreMinimality, KERNEL_VERSION};
use super::result::{KernelAttempt, ObligationResult, Report, StatuteSummary};

/// Whether `c` must not reach the report as it is: a control character
/// (line breaks included), a line or paragraph separator, or a character
/// that changes the direction of the text.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}'
                | '\u{2029}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{061c}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
        )
}

/// `text` with every [`hidden`] character written as a visible escape
/// (`\u{a}` for a line break). Every line of the report goes through here
/// once, so text taken from a statute (an id, a title, a condition, an
/// attribute key or value, a note that quotes them) can never start a
/// line of its own or reorder what is shown.
pub(crate) fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if hidden(c) {
            let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// Writes one line of the report: `text`, escaped, then a line break.
fn line(out: &mut String, text: &str) {
    out.push_str(&escaped(text));
    out.push('\n');
}

/// The solver named in the report.
const SOLVER_WORDS: &str = "the OxiZ 0.3.4 solver";

fn kernel_words() -> String {
    format!("the OxiLean {KERNEL_VERSION} proof kernel")
}

/// How firm a result is, in one fixed sentence per label.
fn firmness(trust: &Trust) -> String {
    match trust {
        Trust::KernelChecked { checker, version } => format!(
            "PROVED - checked by the proof kernel {checker} {version}, and the example case was confirmed by the ordinary Legalis evaluator"
        ),
        Trust::EvaluatorReplayed => {
            "CONFIRMED - the example case was run through the ordinary Legalis evaluator, which confirms it"
                .to_string()
        }
        Trust::SolverReported => format!(
            "REPORTED - this is the report of {SOLVER_WORDS}, not a proof"
        ),
        Trust::ModuloAbstractions => {
            "CONDITIONAL - holds only if the abstractions or assumptions listed are granted; not established"
                .to_string()
        }
        Trust::Unknown => "UNDECIDED - no answer was reached; nothing is established".to_string(),
        Trust::Unsupported => {
            "NOT ANSWERED - the engines in use cannot answer this; nothing is established".to_string()
        }
        _ => "UNKNOWN LABEL - not established".to_string(),
    }
}

fn name(report: &Report, index: usize) -> String {
    report
        .statutes()
        .get(index)
        .map_or_else(|| format!("statute #{index}"), |s| s.id().to_string())
}

/// `text` in parentheses, once.
fn bracketed(text: &str) -> String {
    if text.starts_with('(') && text.ends_with(')') {
        format!(" {text}")
    } else {
        format!(" ({text})")
    }
}

fn precondition(summary: Option<&StatuteSummary>, index: usize) -> String {
    let text = summary
        .and_then(|s| s.preconditions().get(index))
        .map_or_else(String::new, |t| bracketed(t));
    format!("precondition {}{text}", index + 1)
}

fn exception(summary: Option<&StatuteSummary>, id: &str) -> String {
    let text = summary
        .and_then(|s| s.exceptions().iter().find(|(e, _)| e == id))
        .map_or_else(String::new, |(_, d)| format!(" ({d})"));
    format!("exception {id}{text}")
}

/// Who says that no case exists, at the start of a sentence: the solver,
/// and for a conditional result the condition first. A "no case" is never
/// written as a fact.
fn no_case(trust: &Trust) -> String {
    match trust {
        Trust::ModuloAbstractions => {
            format!(
                "Under the abstractions and assumptions of the reading listed in this report, {SOLVER_WORDS} reports"
            )
        }
        _ => capital(&format!("{SOLVER_WORDS} reports")),
    }
}

/// The finding of a result, in a sentence.
fn finding(report: &Report, result: &ObligationResult) -> String {
    let statutes = result.obligation().statutes();
    let first = statutes.first().copied().unwrap_or(0);
    let second = statutes.get(1).copied().unwrap_or(0);
    let summary = report.statutes().get(first);
    let (a, b) = (name(report, first), name(report, second));
    let verdict = result.verdict();
    let open = verdict == Verdict::Open;
    let yes = verdict == Verdict::Holds;
    let reports = no_case(&result.trust());
    match result.statement() {
        Statement::CanApply { .. } if open => format!("Not decided whether {a} can apply."),
        Statement::CanApply { .. } if yes => {
            format!("{a} can apply: there is a case in which it applies.")
        }
        Statement::CanApply { .. } => {
            format!("{reports} no case in which {a} applies (the statute appears dead).")
        }
        Statement::Dead { .. } if open => format!("Not decided whether {a} is dead."),
        Statement::Dead { .. } if yes => {
            format!("{reports} no case in which {a} applies (the statute appears dead).")
        }
        Statement::Dead { .. } => {
            format!("{a} is not dead: there is a case in which it applies.")
        }
        Statement::CanFailToApply { .. } if open => {
            format!("Not decided whether {a} can fail to apply.")
        }
        Statement::CanFailToApply { .. } if yes => {
            format!("{a} can fail to apply: there is a case in which it definitely does not apply.")
        }
        Statement::CanFailToApply { .. } => format!(
            "{reports} no case in which {a} definitely fails to apply (it appears to apply, or to be undecidable, in every case)."
        ),
        Statement::ElementNecessary {
            precondition: i, ..
        } => {
            let p = precondition(summary, *i as usize);
            if open {
                format!("Not decided whether {p} of {a} is needed.")
            } else if yes {
                format!(
                    "{p} of {a} is needed: there is a case in which it alone stands in the way \
                     (the statute is in force, every other precondition holds, no exception applies)."
                )
            } else {
                format!(
                    "{reports} no case in which {p} of {a} alone stands in the way (it appears redundant)."
                )
            }
        }
        Statement::ExceptionDefeats { exception: id, .. } => {
            let e = exception(summary, id);
            if open {
                format!("Not decided whether {e} can defeat {a}.")
            } else if yes {
                format!(
                    "{e} can defeat {a}: there is a case in which every precondition holds and the \
                     exception takes the statute away."
                )
            } else {
                format!("{reports} no case in which {e} defeats {a}.")
            }
        }
        Statement::OppositeEffectsOverlap { .. } if open => {
            format!("Not decided whether {a} and {b}, whose effects are opposite, can both apply.")
        }
        Statement::OppositeEffectsOverlap { .. } if yes => format!(
            "{a} and {b} conflict: there is a case in which both apply although their effects are opposite."
        ),
        Statement::OppositeEffectsOverlap { .. } => format!(
            "{reports} no case in which {a} and {b} both apply (they appear never to conflict)."
        ),
        Statement::AmendmentDiffers { .. } if open => {
            format!("Not decided whether the amendment {b} of {a} changes the outcome.")
        }
        Statement::AmendmentDiffers { .. } if yes => format!(
            "The amendment {b} of {a} changes the outcome: there is a case in which the two versions answer differently."
        ),
        Statement::AmendmentDiffers { .. } => format!(
            "{reports} no case in which the amendment {b} of {a} answers differently (it appears to change nothing)."
        ),
        Statement::Equivalent { .. } if open => {
            format!("Not decided whether {a} and {b} are equivalent.")
        }
        Statement::Equivalent { .. } if yes => format!(
            "{reports} no case in which {a} and {b} answer differently (they appear equivalent)."
        ),
        Statement::Equivalent { .. } => format!(
            "{a} and {b} are not equivalent: there is a case in which they answer differently."
        ),
        _ => "A statement of a kind this report does not know.".to_string(),
    }
}

/// A case in words, or that nothing is known in it.
fn case_words(case: &legalis_core::formal::CaseContext) -> String {
    let lines = case.describe();
    if lines.is_empty() {
        "a case in which nothing is known".to_string()
    } else {
        lines.join("; ")
    }
}

fn result_text(out: &mut String, report: &Report, result: &ObligationResult) {
    line(out, &format!("  - {}", capital(&finding(report, result))));
    line(
        out,
        &format!("    How firm: {}.", firmness(&result.trust())),
    );
    if let Some(case) = result.witness() {
        line(out, &format!("    Example case: {}.", case_words(case)));
    }
    if !result.core().is_empty() {
        line(
            out,
            &format!(
                "    {} reports that these provisions cannot all hold together:",
                capital(SOLVER_WORDS)
            ),
        );
        for member in result.core() {
            line(out, &format!("      * {}", member.text()));
        }
        for member in result.core() {
            match (member.minimality(), member.needed_by()) {
                (CoreMinimality::Shown, Some(case)) => line(
                    out,
                    &format!(
                        "      Without \"{}\", the others hold in {}.",
                        member.text(),
                        if case.describe().is_empty() {
                            case_words(case)
                        } else {
                            format!("the case: {}", case_words(case))
                        }
                    ),
                ),
                (CoreMinimality::Unproven { reason }, _) => line(
                    out,
                    &format!(
                        "      \"{}\" was not shown to be needed ({reason}).",
                        member.text()
                    ),
                ),
                _ => line(
                    out,
                    &format!(
                        "      \"{}\" was not examined; it may not be needed.",
                        member.text()
                    ),
                ),
            }
        }
        if !result.certificate().core_confirmed() {
            line(
                out,
                "      The final set was not confirmed again by the solver.",
            );
        }
    }
    if !result.abstractions().is_empty() {
        line(
            out,
            &format!(
                "    It holds only modulo the abstraction(s) or assumption(s): {}.",
                result.abstractions().join(", ")
            ),
        );
    }
    match result.kernel() {
        KernelAttempt::Checked { modulo, .. } if !modulo.is_empty() => line(
            out,
            &format!(
                "    {} also checked the claim, but only modulo the abstraction(s) {}; the finding rests on the confirmed case.",
                capital(&kernel_words()),
                modulo.join(", ")
            ),
        ),
        KernelAttempt::NotProved { reason } => line(
            out,
            &format!(
                "    {} did not accept the proof ({reason}); the finding rests on the confirmed case.",
                capital(&kernel_words())
            ),
        ),
        KernelAttempt::Undecided { reason } => line(
            out,
            &format!(
                "    {} gave no answer ({reason}); the finding rests on the confirmed case.",
                capital(&kernel_words())
            ),
        ),
        _ => {}
    }
    for note in result.notes() {
        line(out, &format!("    Note: {note}."));
    }
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// What a case is, in the first lines of every report.
const CASE_MODEL: &str = "A case is an answer to each question the evaluation context can be asked (the age, the income, the date, each attribute, each formula, each region or relationship); the formal reading treats these answers as independent of one another. An example case may therefore set the age and an attribute or formula named \"age\" differently; such a case is noted where it cannot be presented as the attributes of one entity. A \"no case\" covers every such combination, so it holds for attribute-based cases as well.";

/// Renders the whole report.
pub(crate) fn render(report: &Report) -> String {
    let mut out = String::new();
    line(
        &mut out,
        &format!("Formal review of {} statute(s).", report.statutes().len()),
    );
    let mut engines = Vec::new();
    if report.used_solver() {
        engines.push(format!(
            "{SOLVER_WORDS} looks for example cases and reports when it finds none"
        ));
    }
    if report.used_kernel() {
        engines.push(format!("{} checks proofs", kernel_words()));
    }
    let engines = if engines.is_empty() {
        "none was used".to_string()
    } else {
        engines.join("; ")
    };
    line(
        &mut out,
        &format!(
            "Engines: {engines}. Every example case is run through the ordinary Legalis evaluator before it is used."
        ),
    );
    line(&mut out, CASE_MODEL);
    let established = report.established().count();
    line(
        &mut out,
        &format!(
            "{established} of {} findings are established (proved by the kernel or confirmed on a case); the others are reports, conditional or undecided, and say so.",
            report.results().len()
        ),
    );
    if report.results().is_empty() {
        line(
            &mut out,
            "No question of the kinds asked applies to these statutes; nothing was examined.",
        );
    }
    for summary in report.statutes() {
        out.push('\n');
        line(
            &mut out,
            &format!("{} - \"{}\"", summary.id(), summary.title()),
        );
        for (i, p) in summary.preconditions().iter().enumerate() {
            line(&mut out, &format!("  Precondition {}: {p}", i + 1));
        }
        for (id, d) in summary.exceptions() {
            line(&mut out, &format!("  Exception {id}: \"{d}\""));
        }
        if !summary.abstractions().is_empty() {
            line(
                &mut out,
                "  Abstractions in its reading (conditions the formal reading does not look into; results about every case hold only modulo them):",
            );
            for a in summary.abstractions() {
                line(
                    &mut out,
                    &format!("    * {} - {} [{}]", a.construct(), a.reason(), a.id()),
                );
            }
        }
        for a in summary.assumptions() {
            line(&mut out, &format!("  Assumption of its reading: {a}"));
        }
        let own: Vec<&ObligationResult> = report
            .results()
            .iter()
            .filter(|r| {
                let s = r.obligation().statutes();
                s.len() == 1 && s.first() == Some(&summary.index())
            })
            .collect();
        if own.is_empty() {
            line(
                &mut out,
                "  No question of the kinds asked applies to this statute on its own; nothing was examined.",
            );
        }
        for result in own {
            result_text(&mut out, report, result);
        }
    }
    let pairs: Vec<&ObligationResult> = report
        .results()
        .iter()
        .filter(|r| r.obligation().statutes().len() > 1)
        .collect();
    if !pairs.is_empty() {
        out.push('\n');
        line(&mut out, "Between statutes");
        for result in pairs {
            result_text(&mut out, report, result);
        }
    }
    out
}
