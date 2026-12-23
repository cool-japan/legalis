//! Conflict resolution between statute versions and the registry's queue
//! of conflicts left to the application.
//!
//! Two versions are ordered when one vector clock happens-before the other
//! (Lamport 1978; Fidge 1988 / Mattern 1989 for vector clocks); the later
//! one wins under every strategy. Only *concurrent* versions, and versions
//! with equal clocks but different content, are conflicts: last write wins
//! and most recent version decide them by timestamp and node id, manual
//! resolution reports them.

use super::{
    ConflictResolver, ConflictStrategy, DistributedError, DistributedRegistry, VersionedStatute,
};
use crate::Statute;

/// The decision of [`ConflictResolver::try_resolve`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Resolution<'a> {
    /// Keep the local version.
    Local(&'a VersionedStatute),
    /// Take the remote version.
    Remote(&'a VersionedStatute),
    /// The versions conflict and the strategy leaves the choice to the
    /// application ([`ConflictStrategy::Manual`]).
    Conflict {
        /// The local version.
        local: &'a VersionedStatute,
        /// The remote version.
        remote: &'a VersionedStatute,
    },
}

/// Whether two versions carry the same statute content.
fn same_content(a: &VersionedStatute, b: &VersionedStatute) -> bool {
    super::same_statute(&a.statute, &b.statute)
}

impl ConflictResolver {
    /// Decides between a local and a remote version.
    ///
    /// * One clock happens-before the other: the later version, under every
    ///   strategy.
    /// * Equal clocks and equal content: the local version.
    /// * Concurrent clocks, or equal clocks with different content: last
    ///   write wins and most recent version pick by timestamp, then by the
    ///   larger node id ([`VersionedStatute::resolve_conflict`]); manual
    ///   resolution returns [`Resolution::Conflict`].
    #[must_use]
    pub fn try_resolve<'a>(
        &self,
        local: &'a VersionedStatute,
        remote: &'a VersionedStatute,
    ) -> Resolution<'a> {
        if local.version.happens_before(&remote.version) {
            return Resolution::Remote(remote);
        }
        if remote.version.happens_before(&local.version) {
            return Resolution::Local(local);
        }
        if local.version == remote.version && same_content(local, remote) {
            return Resolution::Local(local);
        }
        match self.strategy {
            ConflictStrategy::LastWriteWins | ConflictStrategy::MostRecentVersion => {
                let winner = VersionedStatute::resolve_conflict(local, remote);
                if std::ptr::eq(winner, local) {
                    Resolution::Local(local)
                } else {
                    Resolution::Remote(remote)
                }
            }
            ConflictStrategy::Manual => Resolution::Conflict { local, remote },
        }
    }
}

/// What [`DistributedRegistry::merge_checked`] did with a remote version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeOutcome {
    /// No version was held; the remote version was stored.
    Inserted,
    /// The local version was kept (it is newer, equal, or won).
    KeptLocal,
    /// The remote version replaced the local one.
    TookRemote,
    /// The versions conflict; the local version stays and the conflict is
    /// queued ([`DistributedRegistry::pending_conflicts`]).
    Conflict,
}

/// A conflict waiting for the application.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingConflict {
    /// The version held locally (still in effect).
    pub local: VersionedStatute,
    /// The conflicting remote versions received, distinct, oldest first.
    pub remotes: Vec<VersionedStatute>,
}

/// How the application resolves a [`PendingConflict`].
#[derive(Debug, Clone)]
pub enum ConflictChoice {
    /// Keep the local content.
    Local,
    /// Take the content of `remotes[index]`.
    Remote(usize),
    /// Replace both with new content (for example a merge of the two).
    Replace(Box<Statute>),
}

impl DistributedRegistry {
    /// Merges a remote version with the registry's [`ConflictResolver`] and
    /// reports what happened.
    ///
    /// When concurrent versions are decided (last write wins, most recent
    /// version), the kept version's clock absorbs the other's, so that
    /// every node that sees both versions ends with the same version and
    /// clock. Under [`ConflictStrategy::Manual`] a conflict is queued and
    /// the local version stays in effect until
    /// [`DistributedRegistry::resolve_pending`].
    pub fn merge_checked(&mut self, remote: VersionedStatute) -> MergeOutcome {
        let id = remote.statute.id.clone();
        let Some(local) = self.statutes.get(&id) else {
            self.statutes.insert(id, remote);
            return MergeOutcome::Inserted;
        };
        let ordered = local.version.happens_before(&remote.version)
            || remote.version.happens_before(&local.version);
        match self.resolver.try_resolve(local, &remote) {
            Resolution::Local(_) => {
                if !ordered && let Some(kept) = self.statutes.get_mut(&id) {
                    kept.version.merge(&remote.version);
                }
                MergeOutcome::KeptLocal
            }
            Resolution::Remote(_) => {
                let mut winner = remote.clone();
                if !ordered {
                    winner.version.merge(&local.version);
                }
                self.statutes.insert(id.clone(), winner);
                // A newer version supersedes a queued conflict only if it
                // descends from every version in it.
                let resolved = self.conflicts.get(&id).is_some_and(|c| {
                    c.remotes
                        .iter()
                        .chain(std::iter::once(&c.local))
                        .all(|v| v.version.happens_before(&remote.version))
                });
                if resolved {
                    self.conflicts.remove(&id);
                }
                MergeOutcome::TookRemote
            }
            Resolution::Conflict { local, .. } => {
                let local = local.clone();
                let entry = self.conflicts.entry(id).or_insert_with(|| PendingConflict {
                    local,
                    remotes: Vec::new(),
                });
                if !entry.remotes.contains(&remote) {
                    entry.remotes.push(remote);
                }
                MergeOutcome::Conflict
            }
        }
    }

    /// The conflicts waiting for the application, by statute id.
    #[must_use]
    pub fn pending_conflicts(&self) -> Vec<&PendingConflict> {
        self.conflicts.values().collect()
    }

    /// The conflict pending for `id`.
    #[must_use]
    pub fn pending_conflict(&self, id: &str) -> Option<&PendingConflict> {
        self.conflicts.get(id)
    }

    /// Resolves the conflict pending for `id`.
    ///
    /// The resolved version carries the chosen content, a clock that
    /// absorbs every version of the conflict and is then incremented for
    /// this node (so it happens-after all of them and replaces them on
    /// every node it reaches), this node as modifier and the registry
    /// clock's time.
    ///
    /// # Errors
    ///
    /// [`DistributedError::NoConflict`] when no conflict is pending for
    /// `id` or the choice names a remote version that does not exist.
    pub fn resolve_pending(
        &mut self,
        id: &str,
        choice: ConflictChoice,
    ) -> Result<&VersionedStatute, DistributedError> {
        let conflict = self
            .conflicts
            .get(id)
            .ok_or_else(|| DistributedError::NoConflict(id.to_string()))?;
        let content = match choice {
            ConflictChoice::Local => conflict.local.statute.clone(),
            ConflictChoice::Remote(index) => conflict
                .remotes
                .get(index)
                .map(|v| v.statute.clone())
                .ok_or_else(|| DistributedError::NoConflict(id.to_string()))?,
            ConflictChoice::Replace(statute) => {
                if statute.id != id {
                    return Err(DistributedError::NoConflict(format!(
                        "{id} (the replacement has id {})",
                        statute.id
                    )));
                }
                *statute
            }
        };
        let mut version = conflict.local.version.clone();
        for remote in &conflict.remotes {
            version.merge(&remote.version);
        }
        if let Some(current) = self.statutes.get(id) {
            version.merge(&current.version);
        }
        let node = self.node.node_id().clone();
        version.increment(&node);
        let resolved = VersionedStatute {
            statute: content,
            version,
            modified_by: node,
            timestamp: super::unix_seconds(&*self.clock),
        };
        self.conflicts.remove(id);
        self.statutes.insert(id.to_string(), resolved);
        self.statutes
            .get(id)
            .ok_or_else(|| DistributedError::NotFound(id.to_string()))
    }
}
