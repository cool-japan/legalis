//! What a document says, as far as its importer reads it.

use super::{ValidationIssue, ValidationSeverity};
use crate::validation::Validator;
use crate::{InteropError, LegalConverter, LegalFormat};
use ValidationSeverity::{Error, Info, Warning};
use legalis_core::contradiction::{analyze_contradictions, joint_applicability};
use legalis_core::{MAX_CONDITION_DEPTH, Statute, ValidationError};

/// Imports `source` and examines the statutes in it.
pub(super) fn check_source(source: &str, format: LegalFormat) -> Vec<ValidationIssue> {
    let converter = LegalConverter::new();
    let Some(recognized) = converter.recognizes(source, format) else {
        return vec![ValidationIssue::new(
            Warning,
            "FMT003",
            format!("There is no importer for {format:?}: what the document says was not checked"),
        )];
    };
    let (statutes, notes) = match converter.import_uncached(source, format) {
        Ok(result) => result,
        Err(error) => {
            let message = match error {
                InteropError::ParseError(message) => message,
                other => other.to_string(),
            };
            return vec![ValidationIssue::new(
                Error,
                "FMT002",
                format!("The document cannot be read as {format:?}: {message}"),
            )];
        }
    };
    let mut issues = Vec::new();
    // The importer of license expressions has a grammar, and only knows some
    // licenses by name.
    if !recognized && format != LegalFormat::Spdx {
        issues.push(ValidationIssue::new(
            if statutes.is_empty() { Error } else { Warning },
            "FMT001",
            format!("The document has none of the marks of {format:?}"),
        ));
    } else if statutes.is_empty() {
        issues.push(ValidationIssue::new(
            Warning,
            "FMT004",
            "There is no statute in the document",
        ));
    }
    for note in notes.unsupported_features.into_iter().chain(notes.warnings) {
        issues.push(ValidationIssue::new(Warning, "FMT005", note));
    }
    issues.extend(check_statutes(&statutes));
    issues
}

/// Examines every statute for itself, and then all of them together.
pub(super) fn check_statutes(statutes: &[Statute]) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    let mut sound = Vec::new();
    for statute in statutes {
        check_fields(statute, &mut issues);
        // Nothing can be decided about conditions that no evaluator takes.
        if check_conditions(statute, &mut issues) {
            sound.push(statute.clone());
        }
    }
    let report = analyze_contradictions(&sound);
    for found in report.contradictions {
        issues.push(ValidationIssue::new(
            Warning,
            "SEM009",
            format!(
                "Statutes '{}' and '{}' contradict each other: {}",
                found.statute_a_id, found.statute_b_id, found.description
            ),
        ));
    }
    for pair in report.undecided {
        issues.push(ValidationIssue::new(
            Info,
            "SEM010",
            format!(
                "Whether statutes '{}' and '{}' contradict each other was not decided: {}",
                pair.statute_a_id, pair.statute_b_id, pair.reason
            ),
        ));
    }
    issues
}

fn check_fields(statute: &Statute, issues: &mut Vec<ValidationIssue>) {
    let id = &statute.id;
    if id.is_empty() {
        issues.push(ValidationIssue::new(
            Error,
            "SEM001",
            "Statute ID cannot be empty",
        ));
    }
    if statute.title.is_empty() {
        issues.push(
            ValidationIssue::new(Warning, "SEM002", format!("Statute '{id}' has empty title"))
                .with_suggestion("Add a descriptive title"),
        );
    }
    let length = statute.title.chars().count();
    if length > 200 {
        issues.push(
            ValidationIssue::new(
                Warning,
                "SEM003",
                format!("Statute '{id}' has very long title ({length} chars)"),
            )
            .with_suggestion("Consider shortening the title"),
        );
    }
    if statute.effect.description.is_empty() {
        issues.push(ValidationIssue::new(
            Warning,
            "SEM004",
            format!("Statute '{id}' has empty effect description"),
        ));
    }
    if statute.preconditions.len() > 20 {
        issues.push(
            ValidationIssue::new(
                Info,
                "SEM005",
                format!(
                    "Statute '{id}' has many preconditions ({})",
                    statute.preconditions.len()
                ),
            )
            .with_suggestion("Consider simplifying or splitting the statute"),
        );
    }
}

/// Whether the evaluators take the conditions of `statute`.
fn check_conditions(statute: &Statute, issues: &mut Vec<ValidationIssue>) -> bool {
    let id = &statute.id;
    let mut sound = true;
    for exception in &statute.exceptions {
        if let Err(e) = exception.condition.check_nesting() {
            sound = false;
            issues.push(ValidationIssue::new(
                Error,
                "SEM006",
                format!("Statute '{id}', exception '{}': {e}", exception.id),
            ));
        }
    }
    for error in statute.validate() {
        let severity = match &error {
            // Reported above.
            ValidationError::EmptyId
            | ValidationError::EmptyTitle
            | ValidationError::EmptyEffectDescription => continue,
            // Formats have ids like `art. 1`.
            ValidationError::InvalidId(_) => Warning,
            ValidationError::InvalidCondition { .. } => {
                sound = false;
                Error
            }
            ValidationError::ExpiryBeforeEffective { .. } | ValidationError::InvalidVersion => {
                Error
            }
        };
        issues.push(ValidationIssue::new(
            severity,
            "SEM006",
            format!("Statute '{id}': {error}"),
        ));
    }
    if !sound {
        return false;
    }
    match joint_applicability(statute, statute) {
        Ok(Some(_)) => {}
        Ok(None) => issues.push(
            ValidationIssue::new(
                Error,
                "SEM007",
                format!(
                    "Statute '{id}' can never apply: its conditions, exceptions and period of \
                     validity exclude each other"
                ),
            )
            .with_suggestion("Look for conditions that cannot hold together"),
        ),
        Err(reason) => issues.push(ValidationIssue::new(
            Info,
            "SEM008",
            format!("Whether statute '{id}' can ever apply was not decided: {reason}"),
        )),
    }
    // The remaining checks of the validator are on the form of a condition.
    let form = Validator::new()
        .with_max_condition_depth(MAX_CONDITION_DEPTH)
        .with_max_preconditions(usize::MAX)
        .with_require_id(false)
        .validate_statute(statute);
    let about_conditions = |text: &String| text.starts_with("Condition ");
    for text in form.errors.into_iter().chain(form.warnings) {
        if about_conditions(&text) {
            issues.push(ValidationIssue::new(
                Warning,
                "SEM011",
                format!("Statute '{id}': {text}"),
            ));
        }
    }
    true
}
