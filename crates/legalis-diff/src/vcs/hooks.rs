//! What the Git hooks do, and installing them.
//!
//! It asks the `git` program, which runs the hooks and so is there. In a hook,
//! Git tells its children through the environment which index the commit is
//! made from; everything here passes that on.

use super::git::{
    GitHookConfig, ReportFormat, generate_post_commit_hook, generate_pre_commit_hook,
};
use super::{VcsError, VcsResult};
use crate::export::{generate_unified_diff, markdown_escape, markup_escape, one_line};
use crate::{StatuteDiff, diff, has_breaking_changes};
use legalis_core::Statute;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The ending of a statute file: a [`Statute`] as JSON.
pub const STATUTE_SUFFIX: &str = ".statute.json";

/// The line by which a hook of this crate is known, since 0.1.6.
const GENERATED: &str = "# Auto-generated - DO NOT EDIT";

/// The statutes in which two versions of a repository differ.
#[derive(Debug, Clone, Default, Serialize)]
#[non_exhaustive]
pub struct StatuteChanges {
    /// The diffs of the statutes that both versions have.
    pub changed: Vec<StatuteDiff>,
    /// The ids of the new statutes.
    pub added: Vec<String>,
    /// The ids of the statutes that are gone.
    pub removed: Vec<String>,
    /// The files that could not be compared, and why.
    pub problems: Vec<String>,
}

impl StatuteChanges {
    /// Whether no statute differs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
            && self.added.is_empty()
            && self.removed.is_empty()
            && self.problems.is_empty()
    }

    /// Why the changes should not be committed without a second look, one line
    /// for each reason: a breaking change ([`has_breaking_changes`]), a statute
    /// that is gone, a file that could not be compared.
    #[must_use]
    pub fn objections(&self) -> Vec<String> {
        let breaking = self
            .changed
            .iter()
            .filter(|diff| has_breaking_changes(diff));
        let breaking = breaking.map(|diff| {
            let severity = diff.impact.severity;
            format!(
                "statute '{}' has a breaking change ({severity:?})",
                diff.statute_id
            )
        });
        let removed = self.removed.iter();
        breaking
            .chain(removed.map(|id| format!("statute '{id}' is removed")))
            .chain(self.problems.iter().cloned())
            .collect()
    }
}

/// Compares the statutes that are staged for the next commit with the ones of
/// the current commit. This is what the pre-commit hook looks at.
///
/// Statutes are the files that end with [`STATUTE_SUFFIX`]; they are matched by
/// the id of the statute, so a file can be renamed.
///
/// # Errors
///
/// [`VcsError::RepositoryNotFound`] when `repo_path` is in no repository,
/// [`VcsError::Io`] when `git` is missing or fails.
pub fn staged_changes(repo_path: impl AsRef<Path>) -> VcsResult<StatuteChanges> {
    let git = Git::open(repo_path.as_ref())?;
    let head = git.revision("HEAD")?;
    let base = head.map_or_else(|| git.empty_tree(), Ok)?;
    let listed = git.run(&[
        "diff-index",
        "--cached",
        "--name-status",
        "--no-renames",
        "-z",
        &base,
        "--",
    ])?;
    // ":0:path" is the file in the index.
    git.compare(&listed, &base, ":0")
}

/// Compares the statutes of the current commit with the ones of its first
/// parent, and writes a report. This is what the post-commit hook does.
///
/// The report is in the directory of the repository's data (`.git`), as
/// `legalis-diff/<commit>.<md, html, json or diff>`, so that it never becomes a
/// part of a commit. Returns its path, or `None` when no statute differs.
///
/// # Errors
///
/// As [`staged_changes`]; also [`VcsError::InvalidCommit`] when there is no
/// commit.
pub fn write_commit_report(
    repo_path: impl AsRef<Path>,
    format: ReportFormat,
) -> VcsResult<Option<PathBuf>> {
    let git = Git::open(repo_path.as_ref())?;
    let commit = git
        .revision("HEAD")?
        .ok_or_else(|| VcsError::InvalidCommit("HEAD".to_string()))?;
    let parent = git.revision("HEAD^1")?;
    let base = parent.map_or_else(|| git.empty_tree(), Ok)?;
    let listed = git.run(&[
        "diff-tree",
        "-r",
        "--name-status",
        "--no-renames",
        "-z",
        &base,
        &commit,
        "--",
    ])?;
    let changes = git.compare(&listed, &base, &commit)?;
    if changes.is_empty() {
        return Ok(None);
    }
    let (text, extension) = match format {
        ReportFormat::Json => (json(&commit, &changes)?, "json"),
        ReportFormat::Markdown => (markdown(&commit, &changes), "md"),
        ReportFormat::Html => (html(&commit, &changes), "html"),
        ReportFormat::Unified => (unified(&commit, &changes), "diff"),
    };
    let directory = git.path_of(&["--absolute-git-dir"])?.join("legalis-diff");
    std::fs::create_dir_all(&directory)?;
    let path = directory.join(format!("{commit}.{extension}"));
    std::fs::write(&path, text)?;
    Ok(Some(path))
}

/// See [`super::git::install_hooks`].
pub(super) fn install(repo_path: &Path, config: &GitHookConfig) -> VcsResult<()> {
    let mut git = Git::open(repo_path)?;
    // Exactly the repository at the path, even when called from a hook.
    git.isolated = true;
    if let Some(elsewhere) = git.setting("core.hooksPath")? {
        return Err(refused(format!(
            "the repository takes its hooks from {elsewhere:?} (core.hooksPath)"
        )));
    }
    let directory = git.path_of(&["--git-path", "hooks"])?;
    let mut scripts = Vec::new();
    for (name, wanted, script) in [
        (
            "pre-commit",
            config.pre_commit,
            generate_pre_commit_hook(config),
        ),
        (
            "post-commit",
            config.post_commit,
            generate_post_commit_hook(config),
        ),
    ] {
        let path = directory.join(name);
        match std::fs::read(&path) {
            Ok(present) if String::from_utf8_lossy(&present).contains(GENERATED) => {
                scripts.push((path, script));
            }
            Ok(_) if wanted => {
                let path = path.display();
                return Err(refused(format!("{path} is a hook of somebody else")));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound && wanted => {
                scripts.push((path, script));
            }
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err.into()),
            _ => {}
        }
    }
    std::fs::create_dir_all(&directory)?;
    for (path, script) in scripts {
        std::fs::write(&path, script)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

fn refused(why: String) -> VcsError {
    VcsError::Io(io::Error::new(io::ErrorKind::AlreadyExists, why))
}

/// The `git` program, for one repository.
struct Git<'a> {
    path: &'a Path,
    /// Whether to ignore the repository that the environment names.
    isolated: bool,
}

impl<'a> Git<'a> {
    fn open(path: &'a Path) -> VcsResult<Self> {
        let git = Self {
            path,
            isolated: false,
        };
        if !path.is_dir() || !git.output(&["rev-parse", "--git-dir"])?.status.success() {
            return Err(VcsError::RepositoryNotFound(path.to_path_buf()));
        }
        Ok(git)
    }

    fn output(&self, arguments: &[&str]) -> VcsResult<Output> {
        let mut command = Command::new("git");
        command.arg("-C").arg(self.path).args(arguments);
        if self.isolated {
            for name in [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_INDEX_FILE",
                "GIT_COMMON_DIR",
            ] {
                command.env_remove(name);
            }
        }
        let output = command.output();
        output.map_err(|err| io::Error::new(err.kind(), format!("git: {err}")).into())
    }

    fn run(&self, arguments: &[&str]) -> VcsResult<Vec<u8>> {
        let output = self.output(arguments)?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        let name = arguments.first().unwrap_or(&"");
        let said = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(format!("git {name}: {}", said.trim())).into())
    }

    fn line(&self, arguments: &[&str]) -> VcsResult<String> {
        let output = self.run(arguments)?;
        let line = String::from_utf8(output).map_err(io::Error::other)?;
        Ok(line.trim_end_matches(['\n', '\r']).to_string())
    }

    /// The answer of a command that says with status 1 that there is none.
    fn optional(&self, arguments: &[&str]) -> VcsResult<Option<String>> {
        if self.output(arguments)?.status.code() == Some(1) {
            return Ok(None);
        }
        self.line(arguments).map(Some)
    }

    /// The id of a revision, if there is one.
    fn revision(&self, name: &str) -> VcsResult<Option<String>> {
        self.optional(&["rev-parse", "--verify", "--quiet", name])
    }

    fn setting(&self, name: &str) -> VcsResult<Option<String>> {
        self.optional(&["config", "--get", name])
    }

    /// The id of the tree without files: what the first commit is compared
    /// with. It depends on the hash function of the repository.
    fn empty_tree(&self) -> VcsResult<String> {
        let mut command = Command::new("git");
        command.arg("-C").arg(self.path);
        command.args(["hash-object", "-t", "tree", "--stdin", "-w"]);
        // `output` closes the standard input, unless told otherwise.
        let output = command.stdin(std::process::Stdio::null()).output()?;
        if !output.status.success() {
            return Err(io::Error::other("git hash-object failed").into());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// A path from `git rev-parse`, which may be relative to the repository.
    fn path_of(&self, arguments: &[&str]) -> VcsResult<PathBuf> {
        let mut all = vec!["rev-parse"];
        all.extend(arguments);
        Ok(self.path.join(self.line(&all)?))
    }

    /// Compares the files in a `--name-status -z` list between two versions.
    fn compare(&self, listed: &[u8], old: &str, new: &str) -> VcsResult<StatuteChanges> {
        let mut changes = StatuteChanges::default();
        let (mut before, mut after) = (BTreeMap::new(), BTreeMap::new());
        let mut listed_paths = BTreeSet::new();
        let mut fields = listed.split(|byte| *byte == 0);
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            if !path.ends_with(STATUTE_SUFFIX.as_bytes()) {
                continue;
            }
            let Ok(path) = std::str::from_utf8(path) else {
                let path = String::from_utf8_lossy(path);
                changes
                    .problems
                    .push(format!("the file name {path:?} is not UTF-8"));
                continue;
            };
            listed_paths.insert(path);
            // A statute that could not be read before is no reason to refuse
            // one that can be read now.
            if status != b"A"
                && let Ok(statute) = self.statute(old, path)?
            {
                before.insert(statute.id.clone(), statute);
            }
            if status == b"D" {
                continue;
            }
            match self.statute(new, path)? {
                Err(reason) => changes.problems.push(format!("{path}: {reason}")),
                Ok(statute) => {
                    let id = statute.id.clone();
                    if after.insert(id.clone(), statute).is_some() {
                        let problem = format!("{path}: another file has statute '{id}', too");
                        changes.problems.push(problem);
                    }
                }
            }
        }
        for (id, statute) in after {
            match before.remove(&id) {
                None => changes.added.push(id),
                Some(old) => {
                    let diff = diff(&old, &statute)?;
                    if !diff.changes.is_empty() {
                        changes.changed.push(diff);
                    }
                }
            }
        }
        changes.removed = before.into_keys().collect();
        if !changes.added.is_empty() {
            // Not new if a file that is not listed, because it stays as it is,
            // has it as well.
            let all = self.run(&["ls-tree", "-r", "--name-only", "-z", "--full-tree", old])?;
            let others = all
                .split(|byte| *byte == 0)
                .filter_map(|path| std::str::from_utf8(path).ok())
                .filter(|path| path.ends_with(STATUTE_SUFFIX) && !listed_paths.contains(path));
            for path in others {
                let Ok(Statute { id, .. }) = self.statute(old, path)? else {
                    continue;
                };
                if let Some(at) = changes.added.iter().position(|added| *added == id) {
                    changes.added.remove(at);
                    let problem = format!("{path}: another file has statute '{id}', too");
                    changes.problems.push(problem);
                }
            }
        }
        Ok(changes)
    }

    /// A statute file of a version, or why it is none.
    fn statute(&self, version: &str, path: &str) -> VcsResult<Result<Statute, String>> {
        let content = self.run(&["cat-file", "blob", &format!("{version}:{path}")])?;
        Ok(serde_json::from_slice(&content).map_err(|err| format!("this is no statute: {err}")))
    }
}

fn json(commit: &str, changes: &StatuteChanges) -> VcsResult<String> {
    #[derive(Serialize)]
    struct Report<'a> {
        commit: &'a str,
        #[serde(flatten)]
        changes: &'a StatuteChanges,
    }
    Ok(serde_json::to_string_pretty(&Report { commit, changes })?)
}

/// The lists of a report, each with its heading.
fn lists(changes: &StatuteChanges) -> impl Iterator<Item = (&'static str, &Vec<String>)> {
    [
        ("Added", &changes.added),
        ("Removed", &changes.removed),
        ("Not compared", &changes.problems),
    ]
    .into_iter()
    .filter(|(_, items)| !items.is_empty())
}

fn unified(commit: &str, changes: &StatuteChanges) -> String {
    let mut text = format!("# commit {commit}\n");
    for (heading, items) in lists(changes) {
        for item in items {
            let _ = writeln!(text, "# {heading}: {}", one_line(item));
        }
    }
    for diff in &changes.changed {
        let _ = write!(text, "\n{}", generate_unified_diff(diff));
    }
    text
}

fn markdown(commit: &str, changes: &StatuteChanges) -> String {
    let mut text = format!("# Statute changes in {commit}\n");
    for diff in &changes.changed {
        let impact = &diff.impact;
        let _ = writeln!(
            text,
            "\n## {}\n\nSeverity: {:?}\n",
            markdown_escape(&diff.statute_id),
            impact.severity
        );
        for change in &diff.changes {
            let _ = write!(text, "- {}", markdown_escape(&change.description));
            for (name, value) in [("old", &change.old_value), ("new", &change.new_value)] {
                if let Some(value) = value {
                    let _ = write!(text, "; {name}: {}", markdown_escape(value));
                }
            }
            text.push('\n');
        }
    }
    for (heading, items) in lists(changes) {
        let _ = writeln!(text, "\n## {heading}\n");
        for item in items {
            let _ = writeln!(text, "- {}", markdown_escape(item));
        }
    }
    text
}

fn html(commit: &str, changes: &StatuteChanges) -> String {
    let escape = markup_escape;
    let title = format!("Statute changes in {commit}");
    let mut text = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\">\
         <title>{title}</title></head>\n<body>\n<h1>{title}</h1>\n"
    );
    for diff in &changes.changed {
        let _ = writeln!(
            text,
            "<h2>{}</h2>\n<p>Severity: {:?}</p>\n<ul>",
            escape(&diff.statute_id),
            diff.impact.severity
        );
        for change in &diff.changes {
            let _ = write!(text, "<li>{}", escape(&change.description));
            for (tag, value) in [("del", &change.old_value), ("ins", &change.new_value)] {
                if let Some(value) = value {
                    let _ = write!(text, " <{tag}>{}</{tag}>", escape(value));
                }
            }
            text.push_str("</li>\n");
        }
        text.push_str("</ul>\n");
    }
    for (heading, items) in lists(changes) {
        let _ = writeln!(text, "<h2>{heading}</h2>\n<ul>");
        for item in items {
            let _ = writeln!(text, "<li>{}</li>", escape(item));
        }
        text.push_str("</ul>\n");
    }
    text.push_str("</body>\n</html>\n");
    text
}
