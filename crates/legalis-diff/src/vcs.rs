//! Version control system integration for statute diffs.
//!
//! This module provides hooks and integration with version control systems
//! like Git to track statute changes over time.

use crate::{StatuteDiff, VersionInfo, diff};
use legalis_core::Statute;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Errors that can occur during VCS operations.
#[derive(Debug, Error)]
pub enum VcsError {
    #[error("Repository not found at path: {0}")]
    RepositoryNotFound(PathBuf),

    #[error("Invalid commit reference: {0}")]
    InvalidCommit(String),

    #[error("Statute not found in repository: {0}")]
    StatuteNotFound(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("Diff error: {0}")]
    Diff(#[from] crate::DiffError),
}

/// Result type for VCS operations.
pub type VcsResult<T> = Result<T, VcsError>;

/// Represents a commit in the version control system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Commit {
    /// Commit hash or identifier.
    pub id: String,
    /// Author of the commit.
    pub author: String,
    /// Commit message.
    pub message: String,
    /// Timestamp of the commit.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Parent commit IDs.
    pub parents: Vec<String>,
}

/// A statute repository that tracks changes over time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatuteRepository {
    /// Path to the repository.
    pub path: PathBuf,
    /// Current branch name.
    pub current_branch: String,
    /// Commits indexed by ID.
    pub commits: HashMap<String, Commit>,
    /// Statutes indexed by (commit_id, statute_id).
    pub statutes: HashMap<(String, String), Statute>,
}

impl StatuteRepository {
    /// Creates a new statute repository.
    pub fn new<P: AsRef<Path>>(path: P) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            current_branch: "main".to_string(),
            commits: HashMap::new(),
            statutes: HashMap::new(),
        }
    }

    /// Initializes a repository from a directory.
    pub fn init<P: AsRef<Path>>(path: P) -> VcsResult<Self> {
        let repo_path = path.as_ref().to_path_buf();

        if !repo_path.exists() {
            return Err(VcsError::RepositoryNotFound(repo_path));
        }

        Ok(Self::new(repo_path))
    }

    /// Adds a commit to the repository.
    pub fn add_commit(&mut self, commit: Commit, statutes: Vec<Statute>) {
        let commit_id = commit.id.clone();

        for statute in statutes {
            self.statutes
                .insert((commit_id.clone(), statute.id.clone()), statute);
        }

        self.commits.insert(commit_id, commit);
    }

    /// Gets a statute at a specific commit.
    pub fn get_statute(&self, commit_id: &str, statute_id: &str) -> VcsResult<&Statute> {
        self.statutes
            .get(&(commit_id.to_string(), statute_id.to_string()))
            .ok_or_else(|| VcsError::StatuteNotFound(statute_id.to_string()))
    }

    /// Compares a statute between two commits.
    pub fn diff_commits(
        &self,
        old_commit: &str,
        new_commit: &str,
        statute_id: &str,
    ) -> VcsResult<StatuteDiff> {
        let old_statute = self.get_statute(old_commit, statute_id)?;
        let new_statute = self.get_statute(new_commit, statute_id)?;

        let mut diff_result = diff(old_statute, new_statute)?;

        // Add version info based on commits
        diff_result.version_info = Some(VersionInfo {
            old_version: Some(self.get_commit_number(old_commit)),
            new_version: Some(self.get_commit_number(new_commit)),
        });

        Ok(diff_result)
    }

    /// Gets all commits affecting a statute.
    pub fn get_statute_history(&self, statute_id: &str) -> Vec<String> {
        self.statutes
            .keys()
            .filter(|(_, sid)| sid == statute_id)
            .map(|(cid, _)| cid.clone())
            .collect()
    }

    /// Gets a commit by ID.
    pub fn get_commit(&self, commit_id: &str) -> VcsResult<&Commit> {
        self.commits
            .get(commit_id)
            .ok_or_else(|| VcsError::InvalidCommit(commit_id.to_string()))
    }

    /// Lists all commits in chronological order.
    pub fn list_commits(&self) -> Vec<&Commit> {
        let mut commits: Vec<&Commit> = self.commits.values().collect();
        commits.sort_by_key(|c| c.timestamp);
        commits
    }

    /// Gets the commit number (index in chronological order).
    fn get_commit_number(&self, commit_id: &str) -> u32 {
        let commits = self.list_commits();
        commits
            .iter()
            .position(|c| c.id == commit_id)
            .map(|pos| pos as u32 + 1)
            .unwrap_or(0)
    }
}

mod hooks;

/// Git hooks that look after the statutes in a repository.
///
/// The hooks call the program `legalis-diff-hook` of this crate
/// (`cargo install legalis-diff`), or the one that the environment variable
/// `LEGALIS_DIFF_HOOK` names. Without it, the pre-commit hook refuses the
/// commit.
///
/// - The pre-commit hook refuses a commit with a breaking change of a statute,
///   without a statute that was there, or with a statute file that cannot be
///   read ([`git::staged_changes`], [`git::StatuteChanges::objections`]).
/// - The post-commit hook writes a report on the statutes of the commit
///   ([`git::write_commit_report`]).
pub mod git {
    use super::*;

    pub use super::hooks::{STATUTE_SUFFIX, StatuteChanges, staged_changes, write_commit_report};

    /// Configuration for Git hooks.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct GitHookConfig {
        /// Whether to run diff on pre-commit.
        pub pre_commit: bool,
        /// Whether to generate reports on post-commit.
        pub post_commit: bool,
        /// Output format for hook reports.
        pub report_format: ReportFormat,
    }

    /// Report format for Git hooks.
    #[derive(Debug, Clone, Copy, Serialize, Deserialize)]
    pub enum ReportFormat {
        Json,
        Markdown,
        Html,
        Unified,
    }

    impl Default for GitHookConfig {
        fn default() -> Self {
            Self {
                pre_commit: true,
                post_commit: true,
                report_format: ReportFormat::Markdown,
            }
        }
    }

    /// A script that hands over to the program with these arguments.
    fn script(hook: &str, arguments: Option<&str>) -> String {
        let mut script = format!(
            "#!/bin/sh\n\n# Legalis statute diff {hook} hook\n# Auto-generated - DO NOT EDIT\n\n"
        );
        script.push_str(&match arguments {
            None => "exit 0\n".to_string(),
            Some(arguments) => format!(
                "program=${{LEGALIS_DIFF_HOOK:-legalis-diff-hook}}\n\
                 if ! command -v \"$program\" >/dev/null 2>&1; then\n    \
                 echo \"legalis: $program is not installed (cargo install legalis-diff)\" >&2\n    \
                 exit 1\n\
                 fi\n\
                 exec \"$program\" {arguments}\n"
            ),
        });
        script
    }

    /// Generates a Git hook script for pre-commit. It does nothing if the
    /// configuration does not name this hook.
    pub fn generate_pre_commit_hook(config: &GitHookConfig) -> String {
        script("pre-commit", config.pre_commit.then_some("pre-commit"))
    }

    /// Generates a Git hook script for post-commit. It does nothing if the
    /// configuration does not name this hook.
    pub fn generate_post_commit_hook(config: &GitHookConfig) -> String {
        let arguments = match config.report_format {
            ReportFormat::Json => "post-commit --format=json",
            ReportFormat::Markdown => "post-commit --format=markdown",
            ReportFormat::Html => "post-commit --format=html",
            ReportFormat::Unified => "post-commit --format=unified",
        };
        script("post-commit", config.post_commit.then_some(arguments))
    }

    /// Installs the hooks that the configuration names into the repository at
    /// this path. A hook that this crate installed before is replaced, by one
    /// that does nothing if the configuration no longer names it.
    ///
    /// # Errors
    ///
    /// [`VcsError::RepositoryNotFound`] when the path is in no repository.
    /// [`VcsError::Io`] when there is a hook that this crate did not make, when
    /// the repository takes its hooks from elsewhere (`core.hooksPath`), or
    /// when `git` is missing or a file cannot be written.
    pub fn install_hooks<P: AsRef<Path>>(repo_path: P, config: &GitHookConfig) -> VcsResult<()> {
        super::hooks::install(repo_path.as_ref(), config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    fn test_statute() -> Statute {
        Statute::new(
            "test-statute",
            "Test Statute",
            Effect::new(EffectType::Grant, "Test benefit"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        })
    }

    fn test_commit(id: &str, message: &str) -> Commit {
        Commit {
            id: id.to_string(),
            author: "Test Author".to_string(),
            message: message.to_string(),
            timestamp: chrono::Utc::now(),
            parents: Vec::new(),
        }
    }

    #[test]
    fn test_repository_creation() {
        let repo = StatuteRepository::new(std::env::temp_dir().join("legalis-vcs-test-repo"));
        assert_eq!(repo.current_branch, "main");
        assert!(repo.commits.is_empty());
        assert!(repo.statutes.is_empty());
    }

    #[test]
    fn test_add_commit() {
        let mut repo = StatuteRepository::new(std::env::temp_dir().join("legalis-vcs-test-repo"));
        let commit = test_commit("commit1", "Initial commit");
        let statute = test_statute();

        repo.add_commit(commit.clone(), vec![statute.clone()]);

        assert_eq!(repo.commits.len(), 1);
        assert_eq!(repo.statutes.len(), 1);
        assert!(repo.get_statute("commit1", "test-statute").is_ok());
    }

    #[test]
    fn test_diff_commits() {
        let mut repo = StatuteRepository::new(std::env::temp_dir().join("legalis-vcs-test-repo"));

        let statute_v1 = test_statute();
        let mut statute_v2 = statute_v1.clone();
        statute_v2.title = "Updated Test Statute".to_string();

        repo.add_commit(test_commit("commit1", "v1"), vec![statute_v1]);
        repo.add_commit(test_commit("commit2", "v2"), vec![statute_v2]);

        let diff_result = repo.diff_commits("commit1", "commit2", "test-statute");
        assert!(diff_result.is_ok());

        let diff = diff_result.unwrap();
        assert!(!diff.changes.is_empty());
        assert!(diff.version_info.is_some());
    }

    #[test]
    fn test_statute_history() {
        let mut repo = StatuteRepository::new(std::env::temp_dir().join("legalis-vcs-test-repo"));
        let statute = test_statute();

        repo.add_commit(test_commit("commit1", "v1"), vec![statute.clone()]);
        repo.add_commit(test_commit("commit2", "v2"), vec![statute.clone()]);

        let history = repo.get_statute_history("test-statute");
        assert_eq!(history.len(), 2);
    }

    #[test]
    fn test_git_hook_generation() {
        let config = git::GitHookConfig::default();

        let pre_commit = git::generate_pre_commit_hook(&config);
        assert!(pre_commit.contains("#!/bin/sh"));
        assert!(pre_commit.contains("pre-commit"));

        let post_commit = git::generate_post_commit_hook(&config);
        assert!(post_commit.contains("#!/bin/sh"));
        assert!(post_commit.contains("post-commit"));
    }
}
