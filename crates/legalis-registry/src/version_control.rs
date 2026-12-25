use super::*;
use std::fmt;

pub mod commit_crypto;
pub mod merge;

pub use commit_crypto::{
    COMMIT_HASH_PREFIX, COMMIT_PUBLIC_KEY_PREFIX, COMMIT_SIGNATURE_PREFIX,
    decode_commit_public_key, encode_commit_public_key,
};
pub use merge::{MERGE_FIELDS, merge_entries};

/// Branch in the version control system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Branch {
    /// Branch name
    pub name: String,
    /// Branch ID
    pub branch_id: Uuid,
    /// Parent branch (None for main branch)
    pub parent_branch: Option<String>,
    /// Current head commit
    pub head_commit: Option<Uuid>,
    /// When the branch was created
    pub created_at: DateTime<Utc>,
    /// Who created the branch
    pub created_by: String,
    /// Branch description
    pub description: Option<String>,
    /// Whether the branch is protected (cannot be deleted)
    pub protected: bool,
}

impl Branch {
    /// Creates a new branch.
    pub fn new(name: impl Into<String>, created_by: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            branch_id: Uuid::new_v4(),
            parent_branch: None,
            head_commit: None,
            created_at: Utc::now(),
            created_by: created_by.into(),
            description: None,
            protected: false,
        }
    }

    /// Creates a branch from a parent.
    pub fn from_parent(
        name: impl Into<String>,
        parent: impl Into<String>,
        created_by: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            branch_id: Uuid::new_v4(),
            parent_branch: Some(parent.into()),
            head_commit: None,
            created_at: Utc::now(),
            created_by: created_by.into(),
            description: None,
            protected: false,
        }
    }

    /// Sets the branch description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Marks the branch as protected.
    pub fn with_protected(mut self, protected: bool) -> Self {
        self.protected = protected;
        self
    }
}

/// Commit in the version control system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Commit {
    /// Commit ID
    pub commit_id: Uuid,
    /// Branch name
    pub branch_name: String,
    /// Parent commit IDs
    pub parent_commits: Vec<Uuid>,
    /// Statute ID being committed
    pub statute_id: String,
    /// Statute snapshot at this commit
    pub statute_entry: StatuteEntry,
    /// Commit message
    pub message: String,
    /// Who made the commit
    pub author: String,
    /// When the commit was made
    pub timestamp: DateTime<Utc>,
    /// Commit signature (`lgcs1:...`, see [`commit_crypto`])
    pub signature: Option<String>,
    /// Commit hash: `sha256:<hex>` over the snapshot, the commit's
    /// metadata and the parents' hashes (see [`commit_crypto`]); bare hex
    /// in commits written by 0.1.6.
    pub commit_hash: String,
}

impl Commit {
    /// Creates a new commit, timestamped now, with its format-2 content hash
    /// (see [`commit_crypto`]).
    ///
    /// When the snapshot cannot be encoded canonically (a condition nested
    /// deeper than `legalis_core::MAX_CONDITION_DEPTH`) `commit_hash` is
    /// left empty and the commit never verifies; [`Commit::try_new_at`]
    /// reports that case as an error.
    pub fn new(
        branch_name: impl Into<String>,
        statute_id: impl Into<String>,
        statute_entry: StatuteEntry,
        message: impl Into<String>,
        author: impl Into<String>,
    ) -> Self {
        let mut commit = Self::unhashed(
            branch_name.into(),
            statute_id.into(),
            statute_entry,
            message.into(),
            author.into(),
            Utc::now(),
        );
        commit.commit_hash = commit_crypto::commit_hash(&commit, &[]).unwrap_or_default();
        commit
    }

    /// Creates a commit made at `timestamp`, without parents.
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::InvalidInput`] when the snapshot cannot be
    /// encoded canonically.
    pub fn try_new_at(
        branch_name: impl Into<String>,
        statute_id: impl Into<String>,
        statute_entry: StatuteEntry,
        message: impl Into<String>,
        author: impl Into<String>,
        timestamp: DateTime<Utc>,
    ) -> crate::ServiceResult<Self> {
        let mut commit = Self::unhashed(
            branch_name.into(),
            statute_id.into(),
            statute_entry,
            message.into(),
            author.into(),
            timestamp,
        );
        commit.commit_hash = commit_crypto::commit_hash(&commit, &[])?;
        Ok(commit)
    }

    fn unhashed(
        branch_name: String,
        statute_id: String,
        statute_entry: StatuteEntry,
        message: String,
        author: String,
        timestamp: DateTime<Utc>,
    ) -> Self {
        Self {
            commit_id: Uuid::new_v4(),
            branch_name,
            parent_commits: Vec::new(),
            statute_id,
            statute_entry,
            message,
            author,
            timestamp,
            signature: None,
            commit_hash: String::new(),
        }
    }

    /// Adds a parent commit by id and recomputes the hash.
    ///
    /// The id alone does not say what the parent contains, so every parent
    /// enters the hash with an empty parent hash: the result never verifies
    /// inside a [`VersionControlManager`]. Use [`Commit::rehash`] with the
    /// parents' hashes (as [`VersionControlManager::commit`] does) to bind
    /// the history.
    pub fn with_parent(mut self, parent_id: Uuid) -> Self {
        self.parent_commits.push(parent_id);
        let unknown = vec![""; self.parent_commits.len()];
        self.commit_hash = commit_crypto::commit_hash(&self, &unknown).unwrap_or_default();
        self
    }

    /// Recomputes `commit_hash` from the content and `parent_hashes` (one
    /// per parent, in the order of `parent_commits`).
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::Internal`] when the number of hashes differs
    /// from the number of parents; [`crate::ServiceError::InvalidInput`]
    /// when the snapshot cannot be encoded canonically.
    pub fn rehash(&mut self, parent_hashes: &[&str]) -> crate::ServiceResult<()> {
        self.commit_hash = commit_crypto::commit_hash(self, parent_hashes)?;
        Ok(())
    }

    /// Stores an already encoded signature (`lgcs1:...`, as
    /// [`Commit::sign_with`] writes). It is not checked here; the verify
    /// methods check it.
    pub fn with_signature(mut self, signature: impl Into<String>) -> Self {
        self.signature = Some(signature.into());
        self
    }

    /// Verifies the commit signature against `public_key`, the text form of
    /// a legalis-crypto public key
    /// ([`commit_crypto::encode_commit_public_key`]).
    ///
    /// `false` for an unsigned commit, a key or signature in another form,
    /// a signature by another key, and a commit whose content was changed
    /// after signing. [`Commit::verify_signature_with`] says why.
    pub fn verify_signature(&self, public_key: &str) -> bool {
        commit_crypto::decode_commit_public_key(public_key)
            .and_then(|key| self.verify_signature_with(&key))
            .is_ok()
    }

    /// Gets a short commit hash (the first 8 hex digits).
    pub fn short_hash(&self) -> String {
        self.commit_hash
            .strip_prefix(commit_crypto::COMMIT_HASH_PREFIX)
            .unwrap_or(&self.commit_hash)
            .chars()
            .take(8)
            .collect()
    }
}

/// Merge conflict during branch merging.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchMergeConflict {
    /// Field name with conflict
    pub field_name: String,
    /// Value from source branch
    pub source_value: String,
    /// Value from target branch
    pub target_value: String,
    /// Value from common ancestor (if any)
    pub base_value: Option<String>,
}

impl fmt::Display for BranchMergeConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Conflict in '{}': source='{}' vs target='{}'",
            self.field_name, self.source_value, self.target_value
        )
    }
}

/// Result of a branch merge operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeBranchResult {
    /// Merge commit ID
    pub merge_commit_id: Option<Uuid>,
    /// Conflicts encountered
    pub conflicts: Vec<BranchMergeConflict>,
    /// Whether the merge was successful
    pub success: bool,
    /// Merge message
    pub message: String,
}

impl MergeBranchResult {
    /// Checks if there are conflicts.
    pub fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }

    /// Gets conflict count.
    pub fn conflict_count(&self) -> usize {
        self.conflicts.len()
    }
}

/// Pull request status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PullRequestStatus {
    /// Open and awaiting review
    Open,
    /// Under review
    InReview,
    /// Approved and ready to merge
    Approved,
    /// Changes requested
    ChangesRequested,
    /// Merged
    Merged,
    /// Closed without merging
    Closed,
}

/// Review decision on a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewDecision {
    /// Approve the changes
    Approve,
    /// Request changes
    RequestChanges,
    /// Comment only (no approval/rejection)
    Comment,
}

/// Review on a pull request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullRequestReview {
    /// Review ID
    pub review_id: Uuid,
    /// Pull request ID
    pub pull_request_id: Uuid,
    /// Reviewer name
    pub reviewer: String,
    /// Review decision
    pub decision: ReviewDecision,
    /// Review comments
    pub comment: String,
    /// When the review was submitted
    pub submitted_at: DateTime<Utc>,
}

impl PullRequestReview {
    /// Creates a new review.
    pub fn new(
        pull_request_id: Uuid,
        reviewer: impl Into<String>,
        decision: ReviewDecision,
        comment: impl Into<String>,
    ) -> Self {
        Self {
            review_id: Uuid::new_v4(),
            pull_request_id,
            reviewer: reviewer.into(),
            decision,
            comment: comment.into(),
            submitted_at: Utc::now(),
        }
    }
}

/// Pull request for merging branches.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullRequest {
    /// Pull request ID
    pub pr_id: Uuid,
    /// Pull request number (incremental)
    pub pr_number: u32,
    /// Title
    pub title: String,
    /// Description
    pub description: String,
    /// Source branch
    pub source_branch: String,
    /// Target branch
    pub target_branch: String,
    /// Who created the PR
    pub author: String,
    /// Current status
    pub status: PullRequestStatus,
    /// Reviews
    pub reviews: Vec<PullRequestReview>,
    /// Commits included
    pub commits: Vec<Uuid>,
    /// When created
    pub created_at: DateTime<Utc>,
    /// When merged (if merged)
    pub merged_at: Option<DateTime<Utc>>,
    /// Who merged (if merged)
    pub merged_by: Option<String>,
}

impl PullRequest {
    /// Creates a new pull request.
    pub fn new(
        pr_number: u32,
        title: impl Into<String>,
        description: impl Into<String>,
        source_branch: impl Into<String>,
        target_branch: impl Into<String>,
        author: impl Into<String>,
    ) -> Self {
        Self {
            pr_id: Uuid::new_v4(),
            pr_number,
            title: title.into(),
            description: description.into(),
            source_branch: source_branch.into(),
            target_branch: target_branch.into(),
            author: author.into(),
            status: PullRequestStatus::Open,
            reviews: Vec::new(),
            commits: Vec::new(),
            created_at: Utc::now(),
            merged_at: None,
            merged_by: None,
        }
    }

    /// Adds a review to the pull request.
    pub fn add_review(&mut self, review: PullRequestReview) {
        self.reviews.push(review);
        // Update status based on reviews
        self.update_status();
    }

    /// Updates the status based on the latest review of each reviewer. The
    /// author's own approval does not count (their other reviews do).
    fn update_status(&mut self) {
        if self.status == PullRequestStatus::Merged || self.status == PullRequestStatus::Closed {
            return;
        }

        // A comment neither approves nor takes back an earlier decision.
        let mut decisions: HashMap<&str, ReviewDecision> = HashMap::new();
        for review in &self.reviews {
            if review.decision != ReviewDecision::Comment {
                decisions.insert(&review.reviewer, review.decision);
            }
        }
        let approved = decisions
            .iter()
            .any(|(who, d)| *d == ReviewDecision::Approve && *who != self.author);
        let changes_requested = decisions
            .values()
            .any(|d| *d == ReviewDecision::RequestChanges);

        if changes_requested {
            self.status = PullRequestStatus::ChangesRequested;
        } else if approved {
            self.status = PullRequestStatus::Approved;
        } else if !self.reviews.is_empty() {
            self.status = PullRequestStatus::InReview;
        }
    }

    /// Checks if the PR is approved.
    pub fn is_approved(&self) -> bool {
        self.status == PullRequestStatus::Approved
    }

    /// Marks the PR as merged.
    pub fn mark_merged(&mut self, merged_by: impl Into<String>) {
        self.status = PullRequestStatus::Merged;
        self.merged_at = Some(Utc::now());
        self.merged_by = Some(merged_by.into());
    }

    /// Closes the PR without merging.
    pub fn close(&mut self) {
        self.status = PullRequestStatus::Closed;
    }
}

/// Field-level change tracking for blame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldHistory {
    /// Field name
    pub field_name: String,
    /// Old value (serialized)
    pub old_value: Option<String>,
    /// New value (serialized)
    pub new_value: String,
    /// Commit that made the change
    pub commit_id: Uuid,
    /// Who made the change
    pub author: String,
    /// When the change was made
    pub timestamp: DateTime<Utc>,
    /// Commit message
    pub message: String,
}

impl FieldHistory {
    /// Creates a new field history entry.
    pub fn new(
        field_name: impl Into<String>,
        old_value: Option<String>,
        new_value: impl Into<String>,
        commit_id: Uuid,
        author: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            field_name: field_name.into(),
            old_value,
            new_value: new_value.into(),
            commit_id,
            author: author.into(),
            timestamp: Utc::now(),
            message: message.into(),
        }
    }
}

/// Blame information for a specific field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldBlame {
    /// Field name
    pub field_name: String,
    /// Current value
    pub current_value: String,
    /// Who last modified this field
    pub last_author: String,
    /// When last modified
    pub last_modified: DateTime<Utc>,
    /// Commit that last modified this field
    pub last_commit_id: Uuid,
    /// Complete history of this field
    pub history: Vec<FieldHistory>,
}

impl FieldBlame {
    /// Creates a new field blame.
    pub fn new(field_name: impl Into<String>, current_value: impl Into<String>) -> Self {
        Self {
            field_name: field_name.into(),
            current_value: current_value.into(),
            last_author: String::new(),
            last_modified: Utc::now(),
            last_commit_id: Uuid::nil(),
            history: Vec::new(),
        }
    }

    /// Adds a history entry.
    pub fn add_history(&mut self, history: FieldHistory) {
        self.last_author = history.author.clone();
        self.last_modified = history.timestamp;
        self.last_commit_id = history.commit_id;
        self.history.push(history);
    }

    /// Gets the number of times this field was modified.
    pub fn modification_count(&self) -> usize {
        self.history.len()
    }

    /// Gets all authors who modified this field.
    pub fn all_authors(&self) -> HashSet<String> {
        self.history.iter().map(|h| h.author.clone()).collect()
    }
}

/// Version control manager.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionControlManager {
    /// All branches
    branches: HashMap<String, Branch>,
    /// All commits
    commits: HashMap<Uuid, Commit>,
    /// All pull requests
    pull_requests: HashMap<Uuid, PullRequest>,
    /// Next PR number
    next_pr_number: u32,
    /// Field-level blame tracking
    field_blame: HashMap<String, HashMap<String, FieldBlame>>, // statute_id -> field_name -> blame
    /// Source of commit timestamps (not serialized: the system clock after
    /// deserialization).
    #[serde(skip)]
    clock: ClockSlot,
}

/// The clock of a [`VersionControlManager`].
#[derive(Debug, Clone)]
struct ClockSlot(Arc<dyn legalis_core::clock::Clock>);

impl Default for ClockSlot {
    fn default() -> Self {
        Self(Arc::new(legalis_core::clock::SystemClock))
    }
}

impl VersionControlManager {
    /// Creates a new version control manager.
    pub fn new() -> Self {
        let mut manager = Self {
            branches: HashMap::new(),
            commits: HashMap::new(),
            pull_requests: HashMap::new(),
            next_pr_number: 1,
            field_blame: HashMap::new(),
            clock: ClockSlot::default(),
        };

        // Create the main branch
        let main_branch = Branch::new("main", "system").with_protected(true);
        manager.branches.insert("main".to_string(), main_branch);

        manager
    }

    /// Takes commit timestamps from `clock` instead of the system clock.
    pub fn with_clock(mut self, clock: Arc<dyn legalis_core::clock::Clock>) -> Self {
        self.clock = ClockSlot(clock);
        self
    }

    /// Creates a new branch.
    ///
    /// A branch created from `parent` starts at the parent's head commit
    /// (as `git branch new parent` does), so later merges find their
    /// common history.
    pub fn create_branch(
        &mut self,
        name: impl Into<String>,
        parent: Option<String>,
        created_by: impl Into<String>,
    ) -> Result<&Branch, String> {
        let name = name.into();
        if self.branches.contains_key(&name) {
            return Err(format!("Branch '{}' already exists", name));
        }

        let branch = if let Some(parent_name) = parent {
            if !self.branches.contains_key(&parent_name) {
                return Err(format!("Parent branch '{}' does not exist", parent_name));
            }
            let head = self.branches.get(&parent_name).and_then(|b| b.head_commit);
            let mut branch = Branch::from_parent(name.clone(), parent_name, created_by);
            branch.head_commit = head;
            branch
        } else {
            Branch::new(name.clone(), created_by)
        };

        Ok(self.branches.entry(name).or_insert(branch))
    }

    /// Deletes a branch.
    pub fn delete_branch(&mut self, name: &str) -> Result<(), String> {
        if name == "main" {
            return Err("Cannot delete main branch".to_string());
        }

        if let Some(branch) = self.branches.get(name) {
            if branch.protected {
                return Err(format!("Branch '{}' is protected", name));
            }
        } else {
            return Err(format!("Branch '{}' does not exist", name));
        }

        self.branches.remove(name);
        Ok(())
    }

    /// Gets a branch.
    pub fn get_branch(&self, name: &str) -> Option<&Branch> {
        self.branches.get(name)
    }

    /// Gets a mutable reference to a branch.
    pub fn get_branch_mut(&mut self, name: &str) -> Option<&mut Branch> {
        self.branches.get_mut(name)
    }

    /// Lists all branches.
    pub fn list_branches(&self) -> Vec<&Branch> {
        self.branches.values().collect()
    }

    /// Creates a commit on `branch_name` whose parent is the branch head,
    /// with a hash that binds the parent's hash (see [`commit_crypto`]).
    pub fn commit(
        &mut self,
        branch_name: impl Into<String>,
        statute_id: impl Into<String>,
        statute_entry: StatuteEntry,
        message: impl Into<String>,
        author: impl Into<String>,
    ) -> Result<Uuid, String> {
        let branch_name = branch_name.into();
        let head = self
            .branches
            .get(&branch_name)
            .ok_or_else(|| format!("Branch '{}' does not exist", branch_name))?
            .head_commit;
        let parents: Vec<Uuid> = head.into_iter().collect();
        self.insert_commit(
            &branch_name,
            statute_id.into(),
            statute_entry,
            message.into(),
            author.into(),
            &parents,
        )
        .map_err(|e| e.to_string())
    }

    /// Builds, hashes and stores a commit with `parents` (which must be in
    /// the store), moves the branch head to it and records blame.
    pub(super) fn insert_commit(
        &mut self,
        branch_name: &str,
        statute_id: String,
        statute_entry: StatuteEntry,
        message: String,
        author: String,
        parents: &[Uuid],
    ) -> crate::ServiceResult<Uuid> {
        let mut commit = Commit::try_new_at(
            branch_name,
            statute_id,
            statute_entry,
            message,
            author,
            self.clock.0.now(),
        )?;
        let mut parent_hashes = Vec::with_capacity(parents.len());
        for parent in parents {
            let hash = self
                .commits
                .get(parent)
                .map(|c| c.commit_hash.clone())
                .ok_or_else(|| crate::ServiceError::invalid(format!("unknown parent {parent}")))?;
            parent_hashes.push(hash);
            commit.parent_commits.push(*parent);
        }
        let refs: Vec<&str> = parent_hashes.iter().map(String::as_str).collect();
        commit.rehash(&refs)?;
        let commit_id = commit.commit_id;
        self.commits.insert(commit_id, commit);
        if let Some(branch) = self.branches.get_mut(branch_name) {
            branch.head_commit = Some(commit_id);
        }
        self.track_field_changes(commit_id);
        Ok(commit_id)
    }

    /// Attaches an already encoded signature (`lgcs1:...`) to a commit.
    ///
    /// The text must be an encoded commit signature; whether it verifies
    /// is decided by [`Commit::verify_signature`] /
    /// [`VersionControlManager::verify_commit_signature`]. Strings in any
    /// other form (0.1.6 accepted any string) are refused.
    #[deprecated(
        since = "0.1.7",
        note = "use sign_commit_with, which computes the signature with a signing key"
    )]
    pub fn sign_commit(
        &mut self,
        commit_id: Uuid,
        signature: impl Into<String>,
    ) -> Result<(), String> {
        let signature = signature.into();
        commit_crypto::check_signature_encoding(&signature).map_err(|e| e.to_string())?;
        if let Some(commit) = self.commits.get_mut(&commit_id) {
            commit.signature = Some(signature);
            Ok(())
        } else {
            Err("Commit not found".to_string())
        }
    }

    /// Signs a stored commit with `signer` (see [`commit_crypto`]).
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::InvalidInput`] for an unknown commit; the
    /// signer's errors.
    pub fn sign_commit_with(
        &mut self,
        commit_id: Uuid,
        signer: &dyn legalis_crypto::sign::Signer,
    ) -> crate::ServiceResult<()> {
        let commit = self
            .commits
            .get_mut(&commit_id)
            .ok_or_else(|| crate::ServiceError::invalid(format!("unknown commit {commit_id}")))?;
        commit.sign_with(signer)
    }

    /// Recomputes the hash of a stored commit from its content and its
    /// parents' stored hashes.
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::InvalidInput`] for an unknown commit or
    /// parent; [`crate::ServiceError::Integrity`] when the hash does not
    /// match (the commit or its history was changed, or it is a 0.1.6
    /// commit: see [`Commit::verify_legacy_v016_hash`]).
    pub fn verify_commit(&self, commit_id: Uuid) -> crate::ServiceResult<()> {
        let commit = self
            .commits
            .get(&commit_id)
            .ok_or_else(|| crate::ServiceError::invalid(format!("unknown commit {commit_id}")))?;
        let mut parent_hashes = Vec::with_capacity(commit.parent_commits.len());
        for parent in &commit.parent_commits {
            let parent_commit = self.commits.get(parent).ok_or_else(|| {
                crate::ServiceError::invalid(format!(
                    "commit {commit_id} names unknown parent {parent}"
                ))
            })?;
            parent_hashes.push(parent_commit.commit_hash.as_str());
        }
        if commit.verify_hash(&parent_hashes) {
            Ok(())
        } else if commit.verify_legacy_v016_hash() {
            Err(crate::ServiceError::Integrity(format!(
                "commit {commit_id} carries a 0.1.6 hash, which covers neither its snapshot nor its parents"
            )))
        } else {
            Err(crate::ServiceError::Integrity(format!(
                "hash of commit {commit_id} does not match its content and parents"
            )))
        }
    }

    /// Verifies a stored commit's hash and its signature with `verifier`;
    /// returns the id of the key that signed it.
    ///
    /// # Errors
    ///
    /// As [`VersionControlManager::verify_commit`] and
    /// [`Commit::verify_signature_with`].
    pub fn verify_commit_signature(
        &self,
        commit_id: Uuid,
        verifier: &dyn legalis_crypto::sign::Verifier,
    ) -> crate::ServiceResult<legalis_crypto::sign::PublicKeyId> {
        self.verify_commit(commit_id)?;
        let commit = self
            .commits
            .get(&commit_id)
            .ok_or_else(|| crate::ServiceError::invalid(format!("unknown commit {commit_id}")))?;
        commit.verify_signature_with(verifier)
    }

    /// Verifies the hash of every commit reachable from the head of
    /// `branch_name`; returns the number of commits checked.
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::InvalidInput`] for an unknown branch; the
    /// first failure of [`VersionControlManager::verify_commit`].
    pub fn verify_branch(&self, branch_name: &str) -> crate::ServiceResult<usize> {
        let branch = self
            .branches
            .get(branch_name)
            .ok_or_else(|| crate::ServiceError::invalid(format!("unknown branch {branch_name}")))?;
        let ancestors = self.ancestors(branch.head_commit);
        for id in &ancestors {
            self.verify_commit(*id)?;
        }
        Ok(ancestors.len())
    }

    /// Every commit reachable from `head` (inclusive), parents before
    /// children, each once.
    pub(super) fn ancestors(&self, head: Option<Uuid>) -> Vec<Uuid> {
        let mut order = Vec::new();
        let mut done = HashSet::new();
        let mut stack: Vec<(Uuid, bool)> = head.into_iter().map(|h| (h, false)).collect();
        while let Some((id, expanded)) = stack.pop() {
            if expanded {
                order.push(id);
                continue;
            }
            if !done.insert(id) {
                continue;
            }
            let Some(commit) = self.commits.get(&id) else {
                continue;
            };
            stack.push((id, true));
            for parent in commit.parent_commits.iter().rev() {
                if !done.contains(parent) {
                    stack.push((*parent, false));
                }
            }
        }
        order
    }

    /// Gets a commit.
    pub fn get_commit(&self, commit_id: Uuid) -> Option<&Commit> {
        self.commits.get(&commit_id)
    }

    /// Gets commits for a branch.
    pub fn get_branch_commits(&self, branch_name: &str) -> Vec<&Commit> {
        self.commits
            .values()
            .filter(|c| c.branch_name == branch_name)
            .collect()
    }

    /// Gets commit history for a branch (every commit reachable from its
    /// head through the parent links, each once), parents before children.
    pub fn get_commit_history(&self, branch_name: &str) -> Vec<&Commit> {
        let head = self.branches.get(branch_name).and_then(|b| b.head_commit);
        self.ancestors(head)
            .into_iter()
            .filter_map(|id| self.commits.get(&id))
            .collect()
    }

    /// Merges a source branch into a target branch: a three-way merge per
    /// statute against the merge base (see [`merge`](self::merge_entries)).
    ///
    /// Every statute changed on the source since the merge base is merged
    /// field by field with its state on the target. Without conflicts one
    /// merge commit per statute is written on the target, in statute-id
    /// order (the first one has the source head as its second parent, so
    /// every merge commit descends from both histories) and
    /// `merge_commit_id` names the last; with conflicts nothing is
    /// written and every conflict is reported with its base value. A
    /// source whose head is already in the target's history is reported as
    /// up to date (success, no commit).
    pub fn merge_branch(
        &mut self,
        source_branch: &str,
        target_branch: &str,
        author: impl Into<String>,
    ) -> MergeBranchResult {
        merge::merge_branch(self, source_branch, target_branch, author.into())
    }

    /// Creates a pull request.
    pub fn create_pull_request(
        &mut self,
        title: impl Into<String>,
        description: impl Into<String>,
        source_branch: impl Into<String>,
        target_branch: impl Into<String>,
        author: impl Into<String>,
    ) -> Result<Uuid, String> {
        let source_branch = source_branch.into();
        let target_branch = target_branch.into();

        if !self.branches.contains_key(&source_branch) {
            return Err(format!("Source branch '{}' does not exist", source_branch));
        }
        if !self.branches.contains_key(&target_branch) {
            return Err(format!("Target branch '{}' does not exist", target_branch));
        }

        let pr = PullRequest::new(
            self.next_pr_number,
            title,
            description,
            source_branch,
            target_branch,
            author,
        );
        let pr_id = pr.pr_id;
        self.next_pr_number += 1;

        self.pull_requests.insert(pr_id, pr);
        Ok(pr_id)
    }

    /// Adds a review to a pull request.
    pub fn add_review(
        &mut self,
        pr_id: Uuid,
        reviewer: impl Into<String>,
        decision: ReviewDecision,
        comment: impl Into<String>,
    ) -> Result<(), String> {
        if let Some(pr) = self.pull_requests.get_mut(&pr_id) {
            let review = PullRequestReview::new(pr_id, reviewer, decision, comment);
            pr.add_review(review);
            Ok(())
        } else {
            Err("Pull request not found".to_string())
        }
    }

    /// Merges a pull request.
    pub fn merge_pull_request(
        &mut self,
        pr_id: Uuid,
        merged_by: impl Into<String>,
    ) -> Result<MergeBranchResult, String> {
        let (source_branch, target_branch, is_approved) = {
            let pr = self
                .pull_requests
                .get(&pr_id)
                .ok_or("Pull request not found")?;

            if !pr.is_approved() {
                return Err("Pull request is not approved".to_string());
            }

            (
                pr.source_branch.clone(),
                pr.target_branch.clone(),
                pr.is_approved(),
            )
        };

        if !is_approved {
            return Err("Pull request is not approved".to_string());
        }

        let merged_by_str = merged_by.into();
        let result = self.merge_branch(&source_branch, &target_branch, merged_by_str.clone());

        if result.success
            && let Some(pr) = self.pull_requests.get_mut(&pr_id)
        {
            pr.mark_merged(merged_by_str);
        }

        Ok(result)
    }

    /// Gets a pull request.
    pub fn get_pull_request(&self, pr_id: Uuid) -> Option<&PullRequest> {
        self.pull_requests.get(&pr_id)
    }

    /// Lists all pull requests.
    pub fn list_pull_requests(&self) -> Vec<&PullRequest> {
        self.pull_requests.values().collect()
    }

    /// Lists open pull requests.
    pub fn list_open_pull_requests(&self) -> Vec<&PullRequest> {
        self.pull_requests
            .values()
            .filter(|pr| {
                pr.status == PullRequestStatus::Open
                    || pr.status == PullRequestStatus::InReview
                    || pr.status == PullRequestStatus::Approved
            })
            .collect()
    }

    /// Closes a pull request without merging.
    pub fn close_pull_request(&mut self, pr_id: Uuid) -> Result<(), String> {
        if let Some(pr) = self.pull_requests.get_mut(&pr_id) {
            pr.close();
            Ok(())
        } else {
            Err("Pull request not found".to_string())
        }
    }

    /// Tracks field-level changes for blame.
    fn track_field_changes(&mut self, commit_id: Uuid) {
        if let Some(commit) = self.commits.get(&commit_id).cloned() {
            let statute_id = commit.statute_id.clone();

            // Track title changes
            self.track_field(
                &statute_id,
                "title",
                &commit.statute_entry.statute.title,
                commit_id,
                &commit.author,
                &commit.message,
            );

            // Track jurisdiction changes
            self.track_field(
                &statute_id,
                "jurisdiction",
                &commit.statute_entry.jurisdiction,
                commit_id,
                &commit.author,
                &commit.message,
            );

            // Track status changes
            self.track_field(
                &statute_id,
                "status",
                &format!("{:?}", commit.statute_entry.status),
                commit_id,
                &commit.author,
                &commit.message,
            );
        }
    }

    fn track_field(
        &mut self,
        statute_id: &str,
        field_name: &str,
        new_value: &str,
        commit_id: Uuid,
        author: &str,
        message: &str,
    ) {
        let statute_blame = self.field_blame.entry(statute_id.to_string()).or_default();

        let old_value = statute_blame
            .get(field_name)
            .map(|blame| blame.current_value.clone());

        let history = FieldHistory::new(
            field_name,
            old_value.clone(),
            new_value,
            commit_id,
            author,
            message,
        );

        let blame = statute_blame
            .entry(field_name.to_string())
            .or_insert_with(|| FieldBlame::new(field_name, new_value));

        blame.add_history(history);
        blame.current_value = new_value.to_string();
    }

    /// Gets blame information for a field.
    pub fn get_field_blame(&self, statute_id: &str, field_name: &str) -> Option<&FieldBlame> {
        self.field_blame
            .get(statute_id)
            .and_then(|fields| fields.get(field_name))
    }

    /// Gets all blame information for a statute.
    pub fn get_statute_blame(&self, statute_id: &str) -> Option<&HashMap<String, FieldBlame>> {
        self.field_blame.get(statute_id)
    }
}

impl Default for VersionControlManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
