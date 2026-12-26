//! The hooks of `vcs::git` in real repositories, run by `git` itself.
#![cfg(unix)]

use legalis_core::{Effect, EffectType, Statute};
use legalis_diff::vcs::VcsError;
use legalis_diff::vcs::git::{GitHookConfig, ReportFormat, install_hooks, staged_changes};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

struct Repository {
    directory: TempDir,
    /// The program for the hooks.
    program: &'static str,
}

impl Repository {
    fn new() -> Self {
        let repository = Self {
            directory: tempfile::tempdir().expect("directory"),
            program: env!("CARGO_BIN_EXE_legalis-diff-hook"),
        };
        repository.git(&["init", "-q"]);
        repository
    }

    fn with_hooks(format: ReportFormat) -> Self {
        let repository = Self::new();
        let config = GitHookConfig {
            report_format: format,
            ..GitHookConfig::default()
        };
        install_hooks(repository.path(), &config).expect("installed");
        repository
    }

    fn path(&self) -> &Path {
        self.directory.path()
    }

    fn try_git(&self, arguments: &[&str]) -> Output {
        Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
            .args(arguments)
            .current_dir(self.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("LEGALIS_DIFF_HOOK", self.program)
            .output()
            .expect("git runs")
    }

    fn git(&self, arguments: &[&str]) -> String {
        let output = self.try_git(arguments);
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn write(&self, file: &str, statute: &Statute) {
        let json = serde_json::to_vec(statute).expect("json");
        std::fs::write(self.path().join(file), json).expect("written");
    }

    /// Stages everything and commits. The error is what the hook said.
    fn commit(&self) -> Result<(), String> {
        self.git(&["add", "-A"]);
        let output = self.try_git(&["commit", "-qm", "message"]);
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    fn commits(&self) -> String {
        self.git(&["rev-list", "--all", "--count"])
    }

    fn report(&self, extension: &str) -> PathBuf {
        let commit = self.git(&["rev-parse", "HEAD"]);
        let reports = self.path().join(".git/legalis-diff");
        reports.join(format!("{commit}.{extension}"))
    }
}

fn law(id: &str) -> Statute {
    Statute::new(id, "Law", Effect::new(EffectType::Grant, "Benefit"))
}

fn retitled(id: &str) -> Statute {
    let mut law = law(id);
    law.title = "Better <law>".to_string();
    law
}

#[test]
fn a_breaking_change_is_not_committed() {
    let repository = Repository::with_hooks(ReportFormat::Markdown);
    let file = "a file.statute.json";
    repository.write(file, &law("law"));
    repository
        .commit()
        .expect("the first commit, with a new statute");

    // A new title is no breaking change.
    repository.write(file, &retitled("law"));
    repository.commit().expect("a harmless change");
    let report = std::fs::read_to_string(repository.report("md")).expect("report");
    assert!(report.contains("## law\n"), "{report}");
    assert!(report.contains("Better \\<law\\>"), "{report}");

    let mut revoked = retitled("law");
    revoked.effect = Effect::new(EffectType::Revoke, "Benefit");
    repository.write(file, &revoked);
    let said = repository.commit().expect_err("a breaking change");
    assert!(
        said.contains("statute 'law' has a breaking change"),
        "{said}"
    );
    assert_eq!(repository.commits(), "2");

    // With `commit -a`, Git stages into an index of its own.
    repository.git(&["reset", "-q"]);
    assert!(
        !repository
            .try_git(&["commit", "-qam", "m"])
            .status
            .success()
    );
    assert_eq!(repository.commits(), "2");

    repository.git(&["commit", "-qam", "meant so", "--no-verify"]);
    let report = std::fs::read_to_string(repository.report("md")).expect("report");
    assert!(report.contains("Severity: "), "{report}");
}

#[test]
fn what_is_staged_counts_and_not_what_is_in_the_file() {
    let repository = Repository::with_hooks(ReportFormat::Markdown);
    let file = "law.statute.json";
    repository.write(file, &law("law"));
    repository.commit().expect("committed");
    let mut revoked = law("law");
    revoked.effect = Effect::new(EffectType::Revoke, "Benefit");
    repository.write(file, &revoked);
    repository.git(&["add", "-A"]);
    repository.write(file, &law("law"));
    assert!(!repository.try_git(&["commit", "-qm", "m"]).status.success());
}

#[test]
fn a_statute_may_move_but_not_disappear() {
    let repository = Repository::with_hooks(ReportFormat::Json);
    repository.write("law.statute.json", &law("law"));
    repository.write("other.statute.json", &law("other"));
    repository.commit().expect("committed");
    let report = std::fs::read(repository.report("json")).expect("report");
    let report: serde_json::Value = serde_json::from_slice(&report).expect("json");
    assert_eq!(report["added"], serde_json::json!(["law", "other"]));

    std::fs::create_dir(repository.path().join("laws")).expect("directory");
    repository.git(&["mv", "law.statute.json", "laws/law.statute.json"]);
    repository.commit().expect("only moved");
    assert!(!repository.report("json").exists());

    repository.git(&["rm", "-q", "laws/law.statute.json"]);
    let said = repository.commit().expect_err("removed");
    assert!(said.contains("statute 'law' is removed"), "{said}");
}

#[test]
fn a_file_that_is_no_statute_is_refused() {
    let repository = Repository::with_hooks(ReportFormat::Markdown);
    std::fs::write(repository.path().join("law.statute.json"), "{").expect("written");
    let said = repository.commit().expect_err("no statute");
    assert!(
        said.contains("law.statute.json: this is no statute"),
        "{said}"
    );
    repository.write("law.statute.json", &law("law"));
    repository.write("copy.statute.json", &law("law"));
    let said = repository.commit().expect_err("twice");
    assert!(said.contains("another file has statute 'law'"), "{said}");
    // Other files are none of its business.
    std::fs::write(repository.path().join("copy.statute.json"), "{").expect("written");
    std::fs::rename(
        repository.path().join("copy.statute.json"),
        repository.path().join("copy.json"),
    )
    .expect("renamed");
    repository.commit().expect("committed");
}

#[test]
fn a_second_version_in_a_new_file_is_refused() {
    let repository = Repository::with_hooks(ReportFormat::Markdown);
    repository.write("law.statute.json", &law("law"));
    repository.commit().expect("committed");
    let mut revoked = law("law");
    revoked.effect = Effect::new(EffectType::Revoke, "Benefit");
    repository.write("copy.statute.json", &revoked);
    let said = repository
        .commit()
        .expect_err("the first file still has it");
    assert!(said.contains("law.statute.json: another file"), "{said}");
    repository.write("copy.statute.json", &law("another"));
    repository.commit().expect("a new statute");
}

#[test]
fn every_format_has_its_report() {
    for (format, extension, expected) in [
        (ReportFormat::Html, "html", "Better &lt;law&gt;"),
        (ReportFormat::Unified, "diff", "Better <law>"),
        (ReportFormat::Json, "json", "Better <law>"),
    ] {
        let repository = Repository::with_hooks(format);
        repository.write("law.statute.json", &law("law"));
        repository.commit().expect("committed");
        repository.write("law.statute.json", &retitled("law"));
        repository.commit().expect("committed");
        let report = std::fs::read_to_string(repository.report(extension)).expect("report");
        assert!(report.contains(expected), "{report}");
        assert_eq!(repository.git(&["status", "--porcelain"]), "");
    }
}

#[test]
fn without_the_program_nothing_is_committed() {
    let mut repository = Repository::with_hooks(ReportFormat::Markdown);
    repository.program = "legalis-no-such-program";
    repository.write("law.statute.json", &law("law"));
    let said = repository.commit().expect_err("not checked");
    assert!(said.contains("is not installed"), "{said}");
}

#[test]
fn hooks_are_installed_where_git_looks_for_them() {
    let config = GitHookConfig::default();
    let nowhere = tempfile::tempdir().expect("directory");
    let installed = install_hooks(nowhere.path(), &config);
    assert!(matches!(installed, Err(VcsError::RepositoryNotFound(_))));
    assert!(!nowhere.path().join(".git").exists());
    assert!(staged_changes(nowhere.path()).is_err());

    let repository = Repository::new();
    let hook = repository.path().join(".git/hooks/post-commit");
    std::fs::create_dir_all(hook.parent().expect("hooks")).expect("directory");
    std::fs::write(&hook, "#!/bin/sh\necho mine\n").expect("written");
    assert!(install_hooks(repository.path(), &config).is_err());
    assert!(!repository.path().join(".git/hooks/pre-commit").exists());
    assert!(
        std::fs::read_to_string(&hook)
            .expect("hook")
            .contains("mine")
    );
    // Without a report, it is not in the way.
    let mut only_check = config.clone();
    only_check.post_commit = false;
    install_hooks(repository.path(), &only_check).expect("installed");
    assert!(
        std::fs::read_to_string(&hook)
            .expect("hook")
            .contains("mine")
    );
    // The one of this crate can be switched off.
    only_check.pre_commit = false;
    install_hooks(repository.path(), &only_check).expect("installed");
    let hook = std::fs::read_to_string(repository.path().join(".git/hooks/pre-commit"));
    assert!(hook.expect("hook").ends_with("\nexit 0\n"));

    repository.git(&["config", "core.hooksPath", "elsewhere"]);
    assert!(install_hooks(repository.path(), &only_check).is_err());
}

#[test]
fn a_linked_worktree_has_the_hooks_of_its_repository() {
    let repository = Repository::new();
    repository.write("law.statute.json", &law("law"));
    repository.commit().expect("committed");
    let linked = tempfile::tempdir().expect("directory");
    let path = linked.path().join("tree");
    let path_text = path.to_str().expect("UTF-8");
    repository.git(&["worktree", "add", "-q", path_text]);
    // There, `.git` is a file.
    install_hooks(&path, &GitHookConfig::default()).expect("installed");
    assert!(repository.path().join(".git/hooks/pre-commit").exists());
    std::fs::remove_file(path.join("law.statute.json")).expect("removed");
    let committed = repository.try_git(&["-C", path_text, "commit", "-qam", "m"]);
    assert!(!committed.status.success());
}
