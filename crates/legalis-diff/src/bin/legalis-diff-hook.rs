//! The program that the Git hooks of `legalis_diff::vcs::git` call.
//!
//! `legalis-diff-hook pre-commit` ends with 1 when the staged statutes have a
//! breaking change. `legalis-diff-hook post-commit [--format=FORMAT]` writes a
//! report on the last commit.

use legalis_diff::vcs::VcsResult;
use legalis_diff::vcs::git::{ReportFormat, staged_changes, write_commit_report};
use std::process::ExitCode;

const USAGE: &str = "usage: legalis-diff-hook pre-commit
       legalis-diff-hook post-commit [--format=json|markdown|html|unified]";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let done = match arguments[..] {
        ["pre-commit"] => pre_commit(),
        ["post-commit"] => post_commit(ReportFormat::Markdown),
        ["post-commit", "--format=json"] => post_commit(ReportFormat::Json),
        ["post-commit", "--format=markdown"] => post_commit(ReportFormat::Markdown),
        ["post-commit", "--format=html"] => post_commit(ReportFormat::Html),
        ["post-commit", "--format=unified"] => post_commit(ReportFormat::Unified),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    done.unwrap_or_else(|err| {
        eprintln!("legalis: {err}");
        ExitCode::FAILURE
    })
}

fn pre_commit() -> VcsResult<ExitCode> {
    let objections = staged_changes(".")?.objections();
    if objections.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    for objection in objections {
        eprintln!("legalis: {objection}");
    }
    eprintln!("legalis: nothing was committed; `git commit --no-verify` commits nevertheless");
    Ok(ExitCode::FAILURE)
}

fn post_commit(format: ReportFormat) -> VcsResult<ExitCode> {
    if let Some(path) = write_commit_report(".", format)? {
        eprintln!("legalis: the report on the statutes is {}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}
