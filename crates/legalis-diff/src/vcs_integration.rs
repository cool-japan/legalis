//! Statutes under version control with Git.
//!
//! [`StatuteGitRepository`] is a repository in which every statute is a file
//! `statutes/<id>.statute.json` (JSON with sorted keys). Commits, trees and
//! files are Git objects with the ids Git gives them.
//!
//! * [`StatuteGitRepository::init`] and [`StatuteGitRepository::open`] work on
//!   a repository on disk, which Git and every other Git tool can read (cargo
//!   feature `git`, on by default). A commit is on disk when the call returns.
//! * [`StatuteGitRepository::new`] keeps the repository in memory. Nothing is
//!   written to its path.
//!
//! On top of it: comparing and merging branches ([`BranchMerge`],
//! [`PullRequest`]), blame for each part of a statute ([`generate_blame`]),
//! and Git LFS for large statutes ([`LfsClient`]).
//!
//! What it does not do: fetch and push (use Git), sign commits, and touch the
//! files of a working tree. The object ids are SHA-1, as in Git; they identify
//! content but are no protection against someone who sets out to forge it. The
//! author of a commit is whatever the caller says.

use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffResult, StatuteDiff, diff};
use chrono::{DateTime, Utc};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

mod blame;
#[cfg(feature = "git")]
mod disk;
mod history;
mod lfs;
mod merge;
mod objects;
mod store;
#[cfg(test)]
mod tests;
mod tree;

pub use lfs::{LfsClient, LfsPointer};
pub use merge::{BranchMerge, FileConflict, MergeOptions};

use history::{Entry, History, View};
use objects::{Commit, Kind, Person};
use store::{BranchUpdate, Pending, Store};
use tree::{FileChanges, NewFile};

const MAIN: &str = "main";

/// The path of a statute in a repository.
fn statute_path(statute_id: &str) -> String {
    format!(
        "{}/{}",
        objects::STATUTE_DIR,
        objects::file_name(statute_id)
    )
}

/// Git repository for statute management. See the
/// [module documentation](self).
///
/// Two values can work on one repository on disk, in one process or in two. A
/// commit to a branch that has moved in the meantime is refused;
/// [`Self::refresh`] reads what the others did.
#[derive(Debug, Clone)]
pub struct StatuteGitRepository {
    /// Repository path. Changing it has no effect.
    pub path: PathBuf,
    /// The branch that this value commits to and reads from. Not the `HEAD` of
    /// a repository on disk, which stays as it is.
    pub current_branch: String,
    store: Store,
    history: History,
    branches: BTreeMap<String, BranchInfo>,
    lfs: Option<LfsClient>,
}

/// A version of a statute in the repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatuteVersion {
    /// The statute content.
    pub statute: Statute,
    /// The id of the commit.
    pub commit_hash: String,
    /// Commit message.
    pub commit_message: String,
    /// Author, as `Name` or `Name <address>`.
    pub author: String,
    /// When it was committed, in whole seconds.
    pub timestamp: DateTime<Utc>,
}

/// Branch information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchInfo {
    /// Branch name.
    pub name: String,
    /// The id of the newest commit; empty for a branch without commits.
    pub head: String,
    /// Branch description. On disk, `branch.<name>.description` of the
    /// configuration of the repository.
    pub description: Option<String>,
    /// Creation timestamp. Git does not record it: for a branch that was read
    /// from disk it is the oldest entry of the branch's log, or, without a
    /// log, the time of its newest commit.
    pub created_at: DateTime<Utc>,
}

impl BranchInfo {
    fn head(&self) -> Option<&str> {
        (!self.head.is_empty()).then_some(self.head.as_str())
    }
}

/// What goes into a new commit.
struct NewCommit<'a> {
    branch: &'a str,
    parents: Vec<String>,
    tree: String,
    message: &'a str,
    author: Person,
    time: DateTime<Utc>,
}

impl StatuteGitRepository {
    /// Creates a repository in memory. `path` is only remembered: nothing is
    /// read from it or written to it. For a repository on disk use
    /// [`Self::init`] or [`Self::open`].
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::vcs_integration::StatuteGitRepository;
    ///
    /// let repo = StatuteGitRepository::new(std::env::temp_dir().join("legalis-statutes"));
    /// assert_eq!(repo.current_branch(), "main");
    /// assert!(!repo.is_on_disk());
    /// ```
    pub fn new(path: PathBuf) -> Self {
        Self::new_at(path, &SystemClock)
    }

    /// [`Self::new`] at the time of a clock.
    pub fn new_at(path: PathBuf, clock: &dyn Clock) -> Self {
        let mut repository = Self {
            path,
            current_branch: MAIN.to_string(),
            store: Store::Memory(std::collections::HashMap::new()),
            history: History::default(),
            branches: BTreeMap::new(),
            lfs: None,
        };
        repository.add_branch(MAIN, "", Some("Main branch"), clock.now());
        repository
    }

    /// Creates a bare Git repository in an empty or missing directory.
    ///
    /// ```
    /// # #[cfg(feature = "git")] {
    /// use legalis_core::{Effect, EffectType, Statute};
    /// use legalis_diff::vcs_integration::StatuteGitRepository;
    ///
    /// let directory = tempfile::tempdir()?;
    /// let mut repo = StatuteGitRepository::init(directory.path().join("laws.git"))?;
    /// let law = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// let commit = repo.try_commit(law, "Enact the law", "Alice <alice@example.org>")?;
    ///
    /// let again = StatuteGitRepository::open(directory.path().join("laws.git"))?;
    /// assert_eq!(again.log("law")[0].commit_hash, commit);
    /// # }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`ServiceError::Persistence`] when it cannot be created there;
    /// [`ServiceError::Unsupported`] without the cargo feature `git`.
    pub fn init(path: impl Into<PathBuf>) -> ServiceResult<Self> {
        let path = path.into();
        #[cfg(feature = "git")]
        {
            let disk = disk::Disk::init(&path)?;
            Self::read(path, Store::Disk(disk), None)
        }
        #[cfg(not(feature = "git"))]
        {
            let _ = path;
            Err(no_git())
        }
    }

    /// Opens the Git repository at a path: a bare one, or the working tree or
    /// `.git` directory of another. Parent directories are not searched, and
    /// the configuration of the user is not read. All commits of all local
    /// branches are read into memory; [`Self::current_branch`] is the one that
    /// `HEAD` names.
    ///
    /// A statute file that cannot be read (damaged, or a Git LFS object that
    /// is not there) does not prevent opening: see
    /// [`Self::unreadable_statutes`].
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when there is no repository;
    /// [`ServiceError::Integrity`] when its history is damaged or incomplete
    /// (a shallow clone); [`ServiceError::Unsupported`] for SHA-256
    /// repositories and without the cargo feature `git`.
    pub fn open(path: impl Into<PathBuf>) -> ServiceResult<Self> {
        Self::open_inner(path.into(), None)
    }

    /// [`Self::open`] with a client for the Git LFS objects of the repository,
    /// which is also used as by [`Self::set_lfs`].
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    pub fn open_with_lfs(path: impl Into<PathBuf>, client: LfsClient) -> ServiceResult<Self> {
        Self::open_inner(path.into(), Some(client))
    }

    #[cfg(feature = "git")]
    fn open_inner(path: PathBuf, lfs: Option<LfsClient>) -> ServiceResult<Self> {
        let disk = disk::Disk::at(&path)?;
        Self::read(path, Store::Disk(disk), lfs)
    }

    #[cfg(not(feature = "git"))]
    fn open_inner(_path: PathBuf, _lfs: Option<LfsClient>) -> ServiceResult<Self> {
        Err(no_git())
    }

    #[cfg(feature = "git")]
    fn read(path: PathBuf, store: Store, lfs: Option<LfsClient>) -> ServiceResult<Self> {
        let mut repository = Self {
            path,
            current_branch: String::new(),
            store,
            history: History::default(),
            branches: BTreeMap::new(),
            lfs,
        };
        repository.refresh()?;
        Ok(repository)
    }

    /// Reads the branches and commits of a repository on disk again. Branches
    /// without commits stay as they are. In memory there is nothing to read.
    ///
    /// # Errors
    ///
    /// As [`Self::open`]; this value is then unchanged.
    pub fn refresh(&mut self) -> ServiceResult<()> {
        #[cfg(feature = "git")]
        if let Store::Disk(disk) = &self.store {
            let opened = disk.open()?;
            let found = opened.branches()?;
            let head = opened.head_branch()?;
            let heads: Vec<String> = found.iter().map(|branch| branch.head.clone()).collect();
            let view = View::new(self.store.reader()?, self.lfs.as_ref());
            let history = History::load(&view, &heads)?;
            drop(view);

            self.branches.retain(|_, branch| branch.head.is_empty());
            for branch in found {
                let newest = history.position(&branch.head).map(|at| history.at(at).time);
                self.branches.insert(
                    branch.name.clone(),
                    BranchInfo {
                        name: branch.name,
                        head: branch.head,
                        description: branch.description,
                        created_at: branch.created_at.or(newest).unwrap_or_default(),
                    },
                );
            }
            self.history = history;
            if self.current_branch.is_empty() {
                self.current_branch = match head {
                    Some(head) => head,
                    None if self.branches.contains_key(MAIN) => MAIN.to_string(),
                    // `HEAD` names a commit and there is no main branch.
                    None => self.branches.keys().next().cloned().unwrap_or_default(),
                };
            }
            if !self.current_branch.is_empty() && !self.branches.contains_key(&self.current_branch)
            {
                let current = self.current_branch.clone();
                self.add_branch(&current, "", None, SystemClock.now());
            }
        }
        Ok(())
    }

    fn add_branch(
        &mut self,
        name: &str,
        head: &str,
        description: Option<&str>,
        created_at: DateTime<Utc>,
    ) {
        self.branches.insert(
            name.to_string(),
            BranchInfo {
                name: name.to_string(),
                head: head.to_string(),
                description: description.map(str::to_string),
                created_at,
            },
        );
    }

    /// Whether the repository is on disk.
    #[must_use]
    pub fn is_on_disk(&self) -> bool {
        !matches!(self.store, Store::Memory(_))
    }

    /// Commits statutes that are larger than the threshold of the client's
    /// configuration as Git LFS pointers from now on: the content goes to the
    /// Git LFS server, and for a repository on disk also into its
    /// `lfs/objects`. Git LFS is told about each such file in
    /// `.gitattributes`.
    pub fn set_lfs(&mut self, client: Option<LfsClient>) {
        self.lfs = client;
    }

    /// The statute files that could not be read, as text that names the
    /// commit, the statute and the reason. Reading such a version, comparing
    /// it or merging it is an error.
    #[must_use]
    pub fn unreadable_statutes(&self) -> Vec<String> {
        self.history
            .nodes()
            .iter()
            .flat_map(|node| node.changes.values().flatten())
            .filter_map(|entry| Some(entry.unreadable()?.reason.clone()))
            .collect()
    }

    /// Gets the current branch name.
    pub fn current_branch(&self) -> &str {
        &self.current_branch
    }

    /// Creates a new branch at the newest commit of `from_branch` (default:
    /// the current branch).
    ///
    /// # Errors
    ///
    /// When the branch exists, the source branch does not, the name is not
    /// one that Git accepts, or the branch cannot be written to disk.
    pub fn create_branch(&mut self, name: &str, from_branch: Option<&str>) -> Result<(), String> {
        self.create_branch_at(name, from_branch, &SystemClock)
            .map_err(|err| err.to_string())
    }

    /// [`Self::create_branch`] at the time of a clock.
    ///
    /// # Errors
    ///
    /// As [`Self::create_branch`].
    pub fn create_branch_at(
        &mut self,
        name: &str,
        from_branch: Option<&str>,
        clock: &dyn Clock,
    ) -> ServiceResult<()> {
        objects::check_branch_name(name)?;
        if self.branches.contains_key(name) {
            return Err(ServiceError::invalid(format!(
                "Branch '{name}' already exists"
            )));
        }
        let from = from_branch.unwrap_or(&self.current_branch);
        let head = self.branch(from)?.head.clone();
        let now = clock.now();
        // A branch without commits exists only in this value, as in Git.
        if !head.is_empty() {
            let who = Person {
                name: "legalis-diff".to_string(),
                email: String::new(),
            };
            let update = BranchUpdate {
                branch: name,
                from: None,
                to: &head,
                who: &who,
                when: now,
                log: format!("branch: Created from {from}"),
            };
            self.store.write(Pending::default(), &update)?;
        }
        self.add_branch(name, &head, None, now);
        Ok(())
    }

    /// Switches to a different branch.
    pub fn checkout(&mut self, branch: &str) -> Result<(), String> {
        self.branch(branch).map_err(|err| err.to_string())?;
        self.current_branch = branch.to_string();
        Ok(())
    }

    fn branch(&self, name: &str) -> ServiceResult<&BranchInfo> {
        self.branches
            .get(name)
            .ok_or_else(|| ServiceError::invalid(format!("Branch '{name}' not found")))
    }

    /// The position of the newest commit of a branch, if it has commits.
    fn head_of(&self, branch: &str) -> ServiceResult<Option<usize>> {
        let Some(head) = self.branch(branch)?.head() else {
            return Ok(None);
        };
        match self.history.position(head) {
            Some(position) => Ok(Some(position)),
            None => Err(ServiceError::Internal(format!(
                "the head {head} of the branch '{branch}' was not read"
            ))),
        }
    }

    /// Commits a statute version to the current branch and returns the id of
    /// the commit, or an empty string when it could not be committed.
    #[deprecated(
        since = "0.1.7",
        note = "an empty result does not say what went wrong; use `try_commit`"
    )]
    pub fn commit(&mut self, statute: Statute, message: &str, author: &str) -> String {
        self.try_commit(statute, message, author)
            .unwrap_or_default()
    }

    /// Commits a statute version to the current branch and returns the id of
    /// the commit. The other statutes and files stay as they are. A statute
    /// that did not change gives a commit without changes.
    ///
    /// # Errors
    ///
    /// Nothing is committed when an error is returned:
    /// [`ServiceError::InvalidInput`] for a branch that does not exist, an
    /// author that is not `Name` or `Name <address>`, or a statute that cannot
    /// be written; [`ServiceError::Refused`] when the branch on disk has moved
    /// (see [`Self::refresh`]) or is checked out in a working tree;
    /// [`ServiceError::Persistence`] when it cannot be written to disk; the
    /// errors of [`LfsClient::upload`] for a statute that goes there.
    pub fn try_commit(
        &mut self,
        statute: Statute,
        message: &str,
        author: &str,
    ) -> ServiceResult<String> {
        self.try_commit_at(statute, message, author, &SystemClock)
    }

    /// [`Self::try_commit`] at the time of a clock.
    ///
    /// # Errors
    ///
    /// As [`Self::try_commit`].
    pub fn try_commit_at(
        &mut self,
        statute: Statute,
        message: &str,
        author: &str,
        clock: &dyn Clock,
    ) -> ServiceResult<String> {
        let author = Person::parse(author)?;
        let branch = self.current_branch.clone();
        let head = self.head_of(&branch)?;
        self.store.check_writable(&branch)?;
        let mut pending = Pending::default();
        let mut view = View::new(self.store.reader()?, self.lfs.as_ref());
        let file = self.add_statute(&statute, &mut view, &mut pending)?;
        let changes = FileChanges::from([(statute.id, Some(file))]);
        let root = head.map(|at| self.history.at(at).tree.as_str());
        let tree = tree::change_statutes(&view, root, &changes, &mut pending)?;
        let known = view.known;
        self.record(
            pending,
            known,
            NewCommit {
                branch: &branch,
                parents: head
                    .map(|at| self.history.at(at).id.clone())
                    .into_iter()
                    .collect(),
                tree,
                message,
                author,
                time: clock.now(),
            },
        )
    }

    /// Prepares the file of a statute; a large one goes to Git LFS.
    fn add_statute(
        &self,
        statute: &Statute,
        view: &mut View<'_>,
        pending: &mut Pending,
    ) -> ServiceResult<NewFile> {
        let (content, stored) = objects::encode_statute(statute)?;
        let client = self
            .lfs
            .as_ref()
            .filter(|client| client.config().size_threshold < content.len() as u64);
        let lfs = client.is_some();
        if content.len() as u64 > objects::MAX_OBJECT_BYTES {
            return Err(ServiceError::invalid(format!(
                "the statute {:?} has {} bytes, at most {} are stored",
                statute.id,
                content.len(),
                objects::MAX_OBJECT_BYTES
            )));
        }
        let blob = match client {
            Some(client) => {
                let pointer = client.upload(&content)?;
                self.store.write_lfs(&pointer, &content)?;
                pending.add(Kind::Blob, pointer.to_string().into_bytes())
            }
            None => pending.add(Kind::Blob, content),
        };
        view.known.insert(blob.clone(), stored);
        Ok(NewFile { blob, lfs })
    }

    /// Writes a commit, moves the branch to it, and only then takes it up in
    /// memory.
    fn record(
        &mut self,
        mut pending: Pending,
        known: std::collections::HashMap<String, Statute>,
        new: NewCommit<'_>,
    ) -> ServiceResult<String> {
        let commit = Commit {
            tree: new.tree,
            parents: new.parents,
            author: new.author,
            time: new.time,
            message: new.message.to_string(),
        };
        let content = objects::encode_commit(&commit)?;
        // What the commit is once it is read back.
        let commit = objects::parse_commit(&content)?;
        let id = pending.add(Kind::Commit, content);
        let node = {
            let mut view = View::new(self.store.reader()?, self.lfs.as_ref());
            view.known = known;
            self.history.node(&view, &pending, &id, &commit)?
        };
        let from = self.branch(new.branch)?.head().map(str::to_string);
        let kind = if commit.parents.len() > 1 {
            "commit (merge)"
        } else if commit.parents.is_empty() {
            "commit (initial)"
        } else {
            "commit"
        };
        let subject = commit.message.lines().next().unwrap_or_default();
        let update = BranchUpdate {
            branch: new.branch,
            from: from.as_deref(),
            to: &id,
            who: &commit.author,
            when: commit.time,
            log: format!("{kind}: {subject}"),
        };
        self.store.write(pending, &update)?;
        self.history.push(node);
        if let Some(branch) = self.branches.get_mut(new.branch) {
            branch.head = id.clone();
        }
        Ok(id)
    }

    /// Gets all branches, sorted by name.
    pub fn list_branches(&self) -> Vec<&BranchInfo> {
        self.branches.values().collect()
    }

    /// The ids of the statutes that a branch has.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when there is no such branch.
    pub fn statute_ids(&self, branch: &str) -> ServiceResult<Vec<String>> {
        let head = self.head_of(branch)?;
        Ok(head
            .map(|head| self.history.states(head))
            .unwrap_or_default()
            .into_keys()
            .map(str::to_string)
            .collect())
    }

    /// The version of a statute that a branch has.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when there is no such branch or the
    /// branch does not have the statute, whatever other branches have;
    /// the error with which the file could not be read when the repository was
    /// opened or refreshed ([`Self::unreadable_statutes`]):
    /// [`ServiceError::Integrity`] for a damaged file,
    /// [`ServiceError::NotConfigured`] without a client for a Git LFS object,
    /// [`ServiceError::Refused`] or [`ServiceError::Unavailable`] when the Git
    /// LFS server did not give the object. [`Self::refresh`] tries again.
    pub fn statute_on(&self, branch: &str, statute_id: &str) -> ServiceResult<&StatuteVersion> {
        self.head_of(branch)?
            .and_then(|head| self.history.state(head, statute_id))
            .map(Entry::version)
            .unwrap_or_else(|| {
                Err(ServiceError::invalid(format!(
                    "Statute '{statute_id}' not found on branch '{branch}'"
                )))
            })
    }

    /// Compares two branches for a specific statute.
    ///
    /// # Errors
    ///
    /// As [`Self::statute_on`], for either branch.
    pub fn compare_branches(
        &self,
        statute_id: &str,
        branch1: &str,
        branch2: &str,
    ) -> DiffResult<BranchComparison> {
        let statute1 = &self.statute_on(branch1, statute_id)?.statute;
        let statute2 = &self.statute_on(branch2, statute_id)?.statute;
        Ok(BranchComparison {
            statute_id: statute_id.to_string(),
            from_branch: branch1.to_string(),
            to_branch: branch2.to_string(),
            diff: diff(statute1, statute2)?,
        })
    }

    /// The versions of a statute in the history of the current branch, oldest
    /// first: the commits that changed it. Empty when the branch never had the
    /// statute.
    pub fn log(&self, statute_id: &str) -> Vec<&StatuteVersion> {
        self.log_on(&self.current_branch, statute_id)
            .unwrap_or_default()
    }

    /// [`Self::log`] for any branch.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when there is no such branch.
    pub fn log_on(&self, branch: &str, statute_id: &str) -> ServiceResult<Vec<&StatuteVersion>> {
        let head = self.head_of(branch)?;
        Ok(head
            .map(|head| self.history.log(head, statute_id))
            .unwrap_or_default())
    }

    /// Who last changed each part of a statute on a branch: see
    /// [`generate_blame`].
    ///
    /// # Errors
    ///
    /// As [`Self::statute_on`], for the version of the branch and every older
    /// one.
    pub fn blame_on(&self, branch: &str, statute_id: &str) -> ServiceResult<BlameInfo> {
        self.statute_on(branch, statute_id)?;
        let blamed = match self.head_of(branch)? {
            Some(head) => blame::blame(&self.history, head, statute_id)?,
            None => None,
        };
        blamed.ok_or_else(|| ServiceError::Internal("the statute has no history".to_string()))
    }

    /// Merges the branch `source` into the branch `target` with a merge
    /// commit.
    ///
    /// Each statute is merged field by field against the common ancestor of
    /// the branches ([`crate::merge::three_way_merge`]; "ours" is the target).
    /// Other files are merged as wholes. What only one branch changed is taken
    /// over under every strategy. For what both changed differently:
    ///
    /// * [`MergeStrategy::Auto`]: a conflict that has no resolution in the
    ///   options stops the merge;
    /// * [`MergeStrategy::Manual`]: the same, and every statute that both
    ///   branches changed counts as a conflict, even where the changes can be
    ///   combined;
    /// * [`MergeStrategy::Ours`] and [`MergeStrategy::Theirs`]: the value of
    ///   that side is used. One case stays a conflict: branches that were
    ///   merged into each other before, where the files that are not statutes
    ///   merge differently from different common ancestors.
    ///
    /// The merge is one of texts. Whether the merged statute is good law is
    /// for a person to decide.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when a branch does not exist or has no
    /// commits, the branches have no common ancestor, there is nothing to
    /// merge, or a resolution is for a statute that is not in conflict;
    /// otherwise as [`Self::try_commit`]. Nothing is changed by a call that
    /// fails.
    pub fn merge_branches(
        &mut self,
        source: &str,
        target: &str,
        options: &MergeOptions,
    ) -> ServiceResult<BranchMerge> {
        self.merge_branches_at(source, target, options, &SystemClock)
    }

    /// [`Self::merge_branches`] at the time of a clock.
    ///
    /// # Errors
    ///
    /// As [`Self::merge_branches`].
    pub fn merge_branches_at(
        &mut self,
        source: &str,
        target: &str,
        options: &MergeOptions,
        clock: &dyn Clock,
    ) -> ServiceResult<BranchMerge> {
        let author = Person::parse(&options.author)?;
        let commit_of = |branch: &str| {
            self.head_of(branch)?.ok_or_else(|| {
                ServiceError::invalid(format!("the branch '{branch}' has no commits"))
            })
        };
        let (ours, theirs) = (commit_of(target)?, commit_of(source)?);
        self.store.check_writable(target)?;
        let mut pending = Pending::default();
        let mut view = View::new(self.store.reader()?, self.lfs.as_ref());
        let plan = merge::plan(&self.history, &view, &mut pending, (ours, theirs), options)?;
        let (root, mut changes, new, resolved) = match plan {
            merge::Plan::Conflicted(conflicts) => {
                return Ok(BranchMerge::Conflicted { conflicts });
            }
            merge::Plan::Ready {
                root,
                changes,
                new,
                resolved,
            } => (root, changes, new, resolved),
        };
        for statute in new {
            let file = self.add_statute(&statute, &mut view, &mut pending)?;
            changes.insert(statute.id, Some(file));
        }
        for entry in self.history.states(theirs).values() {
            if let Ok(version) = entry.version() {
                view.known
                    .insert(entry.blob.clone(), version.statute.clone());
            }
        }
        let tree = tree::change_statutes(&view, root.as_deref(), &changes, &mut pending)?;
        let known = view.known;
        let default = format!("Merge branch '{source}' into {target}");
        let commit = self.record(
            pending,
            known,
            NewCommit {
                branch: target,
                parents: vec![
                    self.history.at(ours).id.clone(),
                    self.history.at(theirs).id.clone(),
                ],
                tree,
                message: options.message.as_deref().unwrap_or(&default),
                author,
                time: clock.now(),
            },
        )?;
        let statutes = match self.history.position(&commit) {
            Some(at) => self.history.at(at).changes.keys().cloned().collect(),
            None => Vec::new(),
        };
        Ok(BranchMerge::Merged {
            commit,
            statutes,
            resolved,
        })
    }
}

#[cfg(not(feature = "git"))]
fn no_git() -> ServiceError {
    ServiceError::unsupported("Git repositories on disk (cargo feature `git`)")
}

/// Result of comparing two branches.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchComparison {
    /// Statute ID being compared.
    pub statute_id: String,
    /// Source branch.
    pub from_branch: String,
    /// Target branch.
    pub to_branch: String,
    /// The diff between branches.
    pub diff: StatuteDiff,
}

/// Git LFS (Large File Storage) configuration. [`LfsClient::new`] makes a
/// client from it, and [`StatuteGitRepository::set_lfs`] uses that.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LfsConfig {
    /// A statute whose file is longer than this many bytes goes to Git LFS.
    pub size_threshold: u64,
    /// LFS server URL, for example `https://git.example.org/laws.git/info/lfs`.
    pub server_url: String,
    /// Whether LFS is enabled.
    pub enabled: bool,
}

impl Default for LfsConfig {
    fn default() -> Self {
        Self {
            size_threshold: 10 * 1024 * 1024, // 10 MB
            server_url: String::new(),
            enabled: false,
        }
    }
}

impl LfsConfig {
    /// Checks if a statute should use LFS: whether Git LFS is enabled and the
    /// file of the statute is longer than the threshold. `false` for a statute
    /// that cannot be written to a repository at all;
    /// [`Self::try_should_use_lfs`] tells the difference.
    pub fn should_use_lfs(&self, statute: &Statute) -> bool {
        self.try_should_use_lfs(statute).unwrap_or(false)
    }

    /// [`Self::should_use_lfs`] with an error for a statute that has no file.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when the statute cannot be written.
    pub fn try_should_use_lfs(&self, statute: &Statute) -> ServiceResult<bool> {
        if !self.enabled {
            return Ok(false);
        }
        let (content, _) = objects::encode_statute(statute)?;
        Ok(content.len() as u64 > self.size_threshold)
    }
}

/// Pull request for statute changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullRequest {
    /// PR number/ID.
    pub id: String,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Source branch.
    pub source_branch: String,
    /// Target branch.
    pub target_branch: String,
    /// Author.
    pub author: String,
    /// PR state.
    pub state: PullRequestState,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Diffs included in this PR.
    pub diffs: Vec<StatuteDiff>,
}

/// State of a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PullRequestState {
    /// PR is open.
    Open,
    /// PR has been merged.
    Merged,
    /// PR was closed without merging.
    Closed,
    /// PR is in draft state.
    Draft,
}

impl PullRequest {
    /// Creates a new pull request.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::vcs_integration::{PullRequest, PullRequestState};
    ///
    /// let pr = PullRequest::new(
    ///     "1",
    ///     "Update tax statute",
    ///     "Updates age threshold",
    ///     "feature/tax-update",
    ///     "main",
    ///     "alice",
    /// );
    ///
    /// assert_eq!(pr.state, PullRequestState::Open);
    /// ```
    pub fn new(
        id: &str,
        title: &str,
        description: &str,
        source_branch: &str,
        target_branch: &str,
        author: &str,
    ) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            description: description.to_string(),
            source_branch: source_branch.to_string(),
            target_branch: target_branch.to_string(),
            author: author.to_string(),
            state: PullRequestState::Open,
            created_at: Utc::now(),
            diffs: Vec::new(),
        }
    }

    /// Adds a diff to the pull request.
    pub fn add_diff(&mut self, diff: StatuteDiff) {
        self.diffs.push(diff);
    }

    /// Does nothing: without a repository there is nothing to merge, and the
    /// state stays what it is.
    #[deprecated(since = "0.1.7", note = "use `merge_into`, which merges the branches")]
    pub fn merge(&mut self) {}

    /// Merges the source branch into the target branch
    /// ([`StatuteGitRepository::merge_branches`]). The request is
    /// [`PullRequestState::Merged`] only if the merge commit was made; with
    /// open conflicts it stays open.
    ///
    /// ```
    /// use legalis_core::{Effect, EffectType, Statute};
    /// use legalis_diff::vcs_integration::{
    ///     MergeOptions, PullRequest, PullRequestState, StatuteGitRepository,
    /// };
    ///
    /// let mut repo = StatuteGitRepository::new(std::env::temp_dir().join("legalis-repo"));
    /// let mut law = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// repo.try_commit(law.clone(), "Enact", "alice")?;
    /// repo.create_branch("rename", None)?;
    /// repo.checkout("rename")?;
    /// law.title = "Better title".to_string();
    /// repo.try_commit(law, "Rename", "bob")?;
    ///
    /// let mut request = PullRequest::new("1", "Rename", "", "rename", "main", "bob");
    /// let merge = request.merge_into(&mut repo, &MergeOptions::new("alice"))?;
    /// assert!(merge.commit().is_some());
    /// assert_eq!(request.state, PullRequestState::Merged);
    /// assert_eq!(repo.statute_on("main", "law")?.statute.title, "Better title");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when the request is not open; otherwise
    /// as [`StatuteGitRepository::merge_branches`].
    pub fn merge_into(
        &mut self,
        repository: &mut StatuteGitRepository,
        options: &MergeOptions,
    ) -> ServiceResult<BranchMerge> {
        self.merge_into_at(repository, options, &SystemClock)
    }

    /// [`Self::merge_into`] at the time of a clock.
    ///
    /// # Errors
    ///
    /// As [`Self::merge_into`].
    pub fn merge_into_at(
        &mut self,
        repository: &mut StatuteGitRepository,
        options: &MergeOptions,
        clock: &dyn Clock,
    ) -> ServiceResult<BranchMerge> {
        if self.state != PullRequestState::Open {
            return Err(ServiceError::invalid(format!(
                "the pull request {:?} is {:?}, only an open one can be merged",
                self.id, self.state
            )));
        }
        let mut options = options.clone();
        options
            .message
            .get_or_insert_with(|| format!("Merge pull request {}: {}", self.id, self.title));
        let merge = repository.merge_branches_at(
            &self.source_branch,
            &self.target_branch,
            &options,
            clock,
        )?;
        if merge.commit().is_some() {
            self.state = PullRequestState::Merged;
        }
        Ok(merge)
    }

    /// Closes the pull request without merging.
    pub fn close(&mut self) {
        self.state = PullRequestState::Closed;
    }
}

/// Blame information showing who last modified each part of a statute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlameInfo {
    /// Statute ID.
    pub statute_id: String,
    /// Blame entries for different parts.
    pub entries: Vec<BlameEntry>,
}

/// A single blame entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlameEntry {
    /// What was modified.
    pub target: String,
    /// Who made the change.
    pub author: String,
    /// Commit hash.
    pub commit_hash: String,
    /// When it was changed.
    pub timestamp: DateTime<Utc>,
    /// Commit message.
    pub commit_message: String,
}

/// Generates blame information for a statute on the current branch: for the
/// title, every precondition, every exception and every other field that has a
/// value, the commit that last changed it. The entries are named like the
/// targets of a diff ([`crate::ChangeTarget`]).
///
/// A precondition or exception that only moved keeps its commit. What was
/// removed has no entry. `None` when the branch does not have the statute or a
/// version of it cannot be read; [`StatuteGitRepository::blame_on`] tells why.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::vcs_integration::{StatuteGitRepository, generate_blame};
///
/// let mut repo = StatuteGitRepository::new(std::env::temp_dir().join("legalis-repo"));
/// let mut statute = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// repo.try_commit(statute.clone(), "Initial commit", "alice")?;
/// statute.title = "New title".to_string();
/// repo.try_commit(statute, "Rename", "bob")?;
///
/// let blame = generate_blame(&repo, "law").ok_or("no such statute")?;
/// assert_eq!((blame.entries[0].target.as_str(), blame.entries[0].author.as_str()), ("Title", "bob"));
/// assert_eq!((blame.entries[1].target.as_str(), blame.entries[1].author.as_str()), ("Effect", "alice"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn generate_blame(repo: &StatuteGitRepository, statute_id: &str) -> Option<BlameInfo> {
    repo.blame_on(&repo.current_branch, statute_id).ok()
}

/// Merge strategy for conflicting changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStrategy {
    /// Use the version from the current branch.
    Ours,
    /// Use the version from the incoming branch.
    Theirs,
    /// Attempt to merge automatically.
    Auto,
    /// Manual merge required.
    Manual,
}

/// Result of a merge operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeResult {
    /// Whether the merge was successful.
    pub success: bool,
    /// Conflicts that need resolution.
    pub conflicts: Vec<MergeConflict>,
    /// The merged statute (if successful).
    pub merged_statute: Option<Statute>,
}

/// A merge conflict.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeConflict {
    /// What is conflicting.
    pub target: String,
    /// Value from current branch.
    pub ours: String,
    /// Value from incoming branch.
    pub theirs: String,
}

/// Merges two versions of a statute of which no common ancestor is known.
///
/// Without it nobody can say which side changed what, so every difference is a
/// conflict. `Ours` and `Theirs` give that version as a whole; `Auto` succeeds
/// only when there is no difference ([`crate::merge::auto_merge`]); `Manual`
/// never does. The conflicts are listed under every strategy. With a common
/// ancestor use [`crate::merge::three_way_merge`] or
/// [`StatuteGitRepository::merge_branches`].
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::vcs_integration::{merge_statutes, MergeStrategy};
///
/// let statute1 = Statute::new("law", "Version 1", Effect::new(EffectType::Grant, "Benefit"));
/// let statute2 = Statute::new("law", "Version 2", Effect::new(EffectType::Grant, "Benefit"));
///
/// let result = merge_statutes(&statute1, &statute2, MergeStrategy::Ours);
/// assert!(result.success);
/// ```
pub fn merge_statutes(ours: &Statute, theirs: &Statute, strategy: MergeStrategy) -> MergeResult {
    if ours.id != theirs.id {
        return MergeResult {
            success: false,
            conflicts: vec![MergeConflict {
                target: "Statute ID".to_string(),
                ours: ours.id.clone(),
                theirs: theirs.id.clone(),
            }],
            merged_statute: None,
        };
    }

    let conflicts: Vec<MergeConflict> = match diff(ours, theirs) {
        Ok(difference) => difference
            .changes
            .into_iter()
            .map(|change| MergeConflict {
                target: change.target.to_string(),
                ours: change.old_value.unwrap_or_default(),
                theirs: change.new_value.unwrap_or_default(),
            })
            .collect(),
        Err(err) => vec![MergeConflict {
            target: err.to_string(),
            ours: String::new(),
            theirs: String::new(),
        }],
    };
    let merged_statute = match strategy {
        MergeStrategy::Ours => Some(ours.clone()),
        MergeStrategy::Theirs => Some(theirs.clone()),
        MergeStrategy::Auto => {
            crate::merge::auto_merge(ours, theirs, crate::merge::MergeStrategy::Strict)
                .ok()
                .filter(|merged| merged.clean && conflicts.is_empty())
                .map(|merged| merged.statute)
        }
        MergeStrategy::Manual => None,
    };

    MergeResult {
        success: merged_statute.is_some(),
        conflicts,
        merged_statute,
    }
}
