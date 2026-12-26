//! Merging two branches.

use super::history::{Entry, History, View};
use super::store::Pending;
use super::tree::{FileChanges, FileMerge, NewFile, Side, existing_file};
use super::{MergeStrategy, Statute};
use crate::merge::{ConflictResolution, ConflictType, MergeConflict, auto_merge, three_way_merge};
use crate::service_error::{ServiceError, ServiceResult};
use std::collections::{BTreeMap, BTreeSet};

/// How to merge a branch: see [`super::StatuteGitRepository::merge_branches`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MergeOptions {
    /// Who merges, as `Name` or `Name <address>`.
    pub author: String,
    /// What happens to conflicts.
    pub strategy: MergeStrategy,
    /// The decided versions of statutes that are in conflict. A statute that
    /// is not in conflict is refused here.
    pub resolutions: Vec<Statute>,
    /// The message of the merge commit; the default names both branches.
    pub message: Option<String>,
}

impl MergeOptions {
    /// Merges what does not conflict ([`MergeStrategy::Auto`]).
    pub fn new(author: impl Into<String>) -> Self {
        Self {
            author: author.into(),
            strategy: MergeStrategy::Auto,
            resolutions: Vec::new(),
            message: None,
        }
    }

    /// Sets the strategy.
    #[must_use]
    pub fn with_strategy(mut self, strategy: MergeStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// Adds the decided version of a statute that is in conflict.
    #[must_use]
    pub fn with_resolution(mut self, statute: Statute) -> Self {
        self.resolutions.push(statute);
        self
    }

    /// Sets the message of the merge commit.
    #[must_use]
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }
}

/// The conflicts of one file.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FileConflict {
    /// The statute, or `None` for another file.
    pub statute_id: Option<String>,
    /// The path in the repository.
    pub path: String,
    /// What is in conflict. In a merge that was made, how it was resolved.
    pub conflicts: Vec<MergeConflict>,
}

/// The result of merging two branches.
#[derive(Debug, Clone)]
#[must_use]
#[non_exhaustive]
pub enum BranchMerge {
    /// The merge commit was made and the target branch is at it.
    #[non_exhaustive]
    Merged {
        /// The id of the merge commit.
        commit: String,
        /// The statutes that changed in the target branch.
        statutes: Vec<String>,
        /// The conflicts that the strategy or a resolution settled.
        resolved: Vec<FileConflict>,
    },
    /// Conflicts are open; nothing was changed.
    #[non_exhaustive]
    Conflicted {
        /// The files in conflict.
        conflicts: Vec<FileConflict>,
    },
}

impl BranchMerge {
    /// The id of the merge commit, if one was made.
    #[must_use]
    pub fn commit(&self) -> Option<&str> {
        match self {
            Self::Merged { commit, .. } => Some(commit),
            Self::Conflicted { .. } => None,
        }
    }
}

/// What the merge does with a statute of the target branch.
#[derive(Debug, Clone)]
enum Outcome {
    Keep,
    Take,
    New(Box<Statute>),
}

impl Outcome {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Keep, Self::Keep) | (Self::Take, Self::Take) => true,
            (Self::New(a), Self::New(b)) => crate::diff(a, b).is_ok_and(|d| d.changes.is_empty()),
            _ => false,
        }
    }
}

fn whole(description: impl Into<String>, side: Option<Side>) -> MergeConflict {
    MergeConflict {
        conflict_type: ConflictType::IncompatibleChanges,
        description: description.into(),
        resolution: Some(match side {
            Some(Side::Ours) => ConflictResolution::UsedOurs,
            Some(Side::Theirs) => ConflictResolution::UsedTheirs,
            None => ConflictResolution::Unresolved,
        }),
    }
}

fn preferred(strategy: MergeStrategy) -> Option<Side> {
    match strategy {
        MergeStrategy::Ours => Some(Side::Ours),
        MergeStrategy::Theirs => Some(Side::Theirs),
        MergeStrategy::Auto | MergeStrategy::Manual => None,
    }
}

fn side_outcome(side: Option<Side>) -> Outcome {
    match side {
        Some(Side::Theirs) => Outcome::Take,
        _ => Outcome::Keep,
    }
}

/// The merge of one statute with respect to one common ancestor.
fn merge_statute(
    base: Option<&Entry>,
    ours: Option<&Entry>,
    theirs: Option<&Entry>,
    strategy: MergeStrategy,
) -> ServiceResult<(Outcome, Vec<MergeConflict>)> {
    let blob = |entry: Option<&Entry>| entry.map(|entry| entry.blob.clone());
    let (b, o, t) = (blob(base), blob(ours), blob(theirs));
    if o == t || b == t {
        return Ok((Outcome::Keep, Vec::new()));
    }
    if b == o {
        return Ok((Outcome::Take, Vec::new()));
    }
    let side = preferred(strategy);
    let (Some(ours), Some(theirs)) = (ours, theirs) else {
        let conflict = whole(
            "one branch removed the statute and the other one changed it",
            side,
        );
        return Ok((side_outcome(side), vec![conflict]));
    };
    let inner = match strategy {
        MergeStrategy::Ours => crate::merge::MergeStrategy::Ours,
        MergeStrategy::Theirs => crate::merge::MergeStrategy::Theirs,
        MergeStrategy::Auto | MergeStrategy::Manual => crate::merge::MergeStrategy::Strict,
    };
    let (ours, theirs) = (&ours.version()?.statute, &theirs.version()?.statute);
    let merged = match base {
        Some(base) => three_way_merge(&base.version()?.statute, ours, theirs, inner)?,
        None => auto_merge(ours, theirs, inner)?,
    };
    let mut conflicts = merged.conflicts;
    if strategy == MergeStrategy::Manual && conflicts.is_empty() {
        conflicts.push(whole("both branches changed the statute", None));
    }
    Ok((Outcome::New(Box::new(merged.statute)), conflicts))
}

/// The plan of a merge.
pub(super) enum Plan {
    Conflicted(Vec<FileConflict>),
    Ready {
        /// The root tree before the statutes are changed.
        root: Option<String>,
        /// Files that are in the repository already, and removed ones.
        changes: FileChanges,
        /// Statutes that are in no branch yet.
        new: Vec<Statute>,
        resolved: Vec<FileConflict>,
    },
}

pub(super) fn plan(
    history: &History,
    view: &View<'_>,
    pending: &mut Pending,
    (ours, theirs): (usize, usize),
    options: &MergeOptions,
) -> ServiceResult<Plan> {
    let bases = history.merge_bases(ours, theirs);
    if bases.is_empty() {
        return Err(ServiceError::invalid(
            "the branches have no common ancestor",
        ));
    }
    if bases == [theirs] {
        return Err(ServiceError::invalid(
            "there is nothing to merge: the target branch has every commit of the source branch",
        ));
    }
    let mut resolutions: BTreeMap<&str, &Statute> = BTreeMap::new();
    for statute in &options.resolutions {
        if resolutions.insert(&statute.id, statute).is_some() {
            return Err(ServiceError::invalid(format!(
                "there are two resolutions for the statute {:?}",
                statute.id
            )));
        }
    }

    let (mut open, mut resolved) = (Vec::new(), Vec::new());
    let mut changes = FileChanges::new();
    let mut new = Vec::new();
    let side = preferred(options.strategy);
    let base_states: Vec<_> = bases.iter().map(|&base| history.states(base)).collect();
    let (our_states, their_states) = (history.states(ours), history.states(theirs));
    // A statute that neither branch has any more cannot be in conflict.
    let ids: BTreeSet<&str> = our_states
        .keys()
        .chain(their_states.keys())
        .copied()
        .collect();
    for id in ids {
        let (o, t) = (our_states.get(id).copied(), their_states.get(id).copied());
        let mut results = Vec::with_capacity(bases.len());
        for states in &base_states {
            results.push(merge_statute(
                states.get(id).copied(),
                o,
                t,
                options.strategy,
            )?);
        }
        let same = results
            .windows(2)
            .all(|pair| pair[0].0.same(&pair[1].0) && pair[0].1.is_empty() == pair[1].1.is_empty());
        let (mut outcome, mut conflicts) = if same {
            results.swap_remove(0)
        } else {
            // The branches were merged into each other before, and what the
            // merge gives depends on which common ancestor is taken.
            let conflict = whole(
                "the branches have several common ancestors, and the merge depends on which one \
                 is taken",
                side,
            );
            (side_outcome(side), vec![conflict])
        };
        if !conflicts.is_empty() {
            let resolution = resolutions.remove(id);
            if let Some(statute) = resolution {
                outcome = Outcome::New(Box::new(statute.clone()));
                for conflict in &mut conflicts {
                    conflict.resolution = Some(ConflictResolution::Combined);
                }
            }
            let settled = resolution.is_some() || side.is_some();
            let list = if settled { &mut resolved } else { &mut open };
            list.push(FileConflict {
                statute_id: Some(id.to_string()),
                path: super::statute_path(id),
                conflicts,
            });
        }
        match outcome {
            Outcome::Keep => {}
            Outcome::Take => {
                let file: Option<NewFile> = t
                    .map(|entry| existing_file(view, &entry.blob))
                    .transpose()?;
                changes.insert(id.to_string(), file);
            }
            Outcome::New(statute) => new.push(*statute),
        }
    }
    if let Some(id) = resolutions.keys().next() {
        return Err(ServiceError::invalid(format!(
            "there is a resolution for {id:?}, which is not in conflict"
        )));
    }

    let mut roots = Vec::with_capacity(bases.len());
    let mut file_conflicts = BTreeSet::new();
    for &base in &bases {
        let mut merge = FileMerge {
            view,
            prefer: side,
            conflicts: Vec::new(),
        };
        roots.push(merge.roots(
            Some(&history.at(base).tree),
            &history.at(ours).tree,
            &history.at(theirs).tree,
            pending,
        )?);
        file_conflicts.extend(merge.conflicts);
    }
    if roots.windows(2).any(|pair| pair[0] != pair[1]) {
        // No side is right as a whole here, so no strategy settles it.
        open.push(FileConflict {
            statute_id: None,
            path: ".".to_string(),
            conflicts: vec![whole(
                "the branches have several common ancestors, and the merge of the files that are \
                 not statutes depends on which one is taken",
                None,
            )],
        });
    }
    let list = if side.is_some() {
        &mut resolved
    } else {
        &mut open
    };
    list.extend(file_conflicts.into_iter().map(|path| FileConflict {
        statute_id: None,
        path,
        conflicts: vec![whole("both branches changed the file", side)],
    }));
    if !open.is_empty() {
        return Ok(Plan::Conflicted(open));
    }
    Ok(Plan::Ready {
        root: roots.swap_remove(0),
        changes,
        new,
        resolved,
    })
}
