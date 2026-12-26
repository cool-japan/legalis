//! The commits of a repository in memory, and what each of them changed.

use super::StatuteVersion;
use super::lfs::{LfsClient, LfsPointer};
use super::objects::{
    Commit, Kind, STATUTE_DIR, TreeEntry, parse_commit, parse_statute, parse_tree, statute_id_of,
};
use super::store::{Pending, Reader};
use crate::service_error::{ServiceError, ServiceResult};
use chrono::{DateTime, Utc};
use legalis_core::Statute;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};
use std::sync::Arc;

/// The statute files of a commit: statute id to blob id.
pub(super) type Files = BTreeMap<String, String>;

/// Why the content of a statute file cannot be used. An error that can be
/// given again and again.
#[derive(Debug, Clone)]
pub(super) struct Unreadable {
    /// With the statute and the commit.
    pub(super) reason: String,
    kind: fn(String) -> ServiceError,
}

impl Unreadable {
    fn new(statute_id: &str, commit: &str, err: &ServiceError) -> Self {
        let kind: fn(String) -> ServiceError = match err {
            _ if err.is_not_configured() => |what| ServiceError::NotConfigured { what },
            _ if err.is_unsupported() => |what| ServiceError::Unsupported { what },
            ServiceError::Integrity(_) => ServiceError::Integrity,
            ServiceError::InvalidInput(_) => ServiceError::InvalidInput,
            ServiceError::Refused(_) => ServiceError::Refused,
            _ => ServiceError::Unavailable,
        };
        Self {
            reason: format!("statute {statute_id:?} in commit {commit}: {err}"),
            kind,
        }
    }
}

/// A statute file in a commit.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    pub(super) blob: String,
    content: Result<Box<StatuteVersion>, Unreadable>,
}

impl Entry {
    pub(super) fn version(&self) -> ServiceResult<&StatuteVersion> {
        self.content
            .as_deref()
            .map_err(|unreadable| (unreadable.kind)(unreadable.reason.clone()))
    }

    pub(super) fn unreadable(&self) -> Option<&Unreadable> {
        self.content.as_ref().err()
    }
}

/// A commit.
#[derive(Debug, Clone)]
pub(super) struct Node {
    pub(super) id: String,
    /// Positions of the parents, all smaller than the own position.
    pub(super) parents: Vec<usize>,
    /// Id of the root tree.
    pub(super) tree: String,
    /// Read, outside of tests, when a repository is opened from a directory.
    #[cfg_attr(not(feature = "git"), allow(dead_code))]
    pub(super) time: DateTime<Utc>,
    /// What differs from the first parent; `None`: the file was removed.
    pub(super) changes: BTreeMap<String, Option<Entry>>,
    /// The statutes whose version is that of no parent.
    introduced: BTreeSet<String>,
}

/// All commits, every one after its parents.
#[derive(Debug, Clone, Default)]
pub(super) struct History {
    nodes: Vec<Node>,
    index: HashMap<String, usize>,
}

/// Reads objects, also those that are about to be written.
pub(super) struct View<'a> {
    pub(super) reader: Reader<'a>,
    pub(super) lfs: Option<&'a LfsClient>,
    /// The statutes behind some blobs, so that they are not read again.
    pub(super) known: HashMap<String, Statute>,
    files: RefCell<lru::LruCache<String, Arc<Files>>>,
}

impl<'a> View<'a> {
    pub(super) fn new(reader: Reader<'a>, lfs: Option<&'a LfsClient>) -> Self {
        Self {
            reader,
            lfs,
            known: HashMap::new(),
            files: RefCell::new(lru::LruCache::new(
                std::num::NonZeroUsize::MIN.saturating_add(31),
            )),
        }
    }

    pub(super) fn tree(&self, id: &str, pending: &Pending) -> ServiceResult<Vec<TreeEntry>> {
        match pending
            .0
            .iter()
            .find(|(new, kind, _)| new == id && *kind == Kind::Tree)
        {
            Some((_, _, content)) => parse_tree(content),
            None => self.reader.read_tree(id),
        }
    }

    /// The statute files under a root tree.
    fn statutes(&self, root: &str, pending: &Pending) -> ServiceResult<Arc<Files>> {
        let directory = self
            .tree(root, pending)?
            .into_iter()
            .find(|entry| entry.name == STATUTE_DIR.as_bytes() && entry.is_tree());
        let Some(directory) = directory else {
            return Ok(Arc::default());
        };
        if let Some(files) = self.files.borrow_mut().get(&directory.id) {
            return Ok(Arc::clone(files));
        }
        let files: Files = self
            .tree(&directory.id, pending)?
            .into_iter()
            .filter(is_plain_file)
            .filter_map(|entry| Some((statute_id_of(&entry.name)?, entry.id)))
            .collect();
        let files = Arc::new(files);
        self.files
            .borrow_mut()
            .put(directory.id, Arc::clone(&files));
        Ok(files)
    }

    fn statute(&self, blob: &str, id: &str) -> ServiceResult<Statute> {
        if let Some(statute) = self.known.get(blob) {
            return Ok(statute.clone());
        }
        let content = self.reader.read(blob, Kind::Blob)?;
        let fetched;
        let content: &[u8] = if LfsPointer::is_pointer(&content) {
            fetched = self.fetch(&LfsPointer::parse(&content)?)?;
            &fetched
        } else {
            &content
        };
        parse_statute(content, id).map_err(ServiceError::Integrity)
    }

    fn fetch(&self, pointer: &LfsPointer) -> ServiceResult<Vec<u8>> {
        if let Some(content) = self.reader.read_lfs(pointer)? {
            return Ok(content);
        }
        match self.lfs {
            Some(client) => client.download(pointer),
            None => Err(ServiceError::not_configured(format!(
                "a Git LFS client to fetch the object {}",
                pointer.oid()
            ))),
        }
    }
}

pub(super) fn is_plain_file(entry: &TreeEntry) -> bool {
    matches!(entry.mode.as_str(), "100644" | "100755" | "100664")
}

impl History {
    /// Reads all commits that can be reached from the given ones.
    #[cfg_attr(not(feature = "git"), allow(dead_code))]
    pub(super) fn load(view: &View<'_>, heads: &[String]) -> ServiceResult<Self> {
        let mut commits: HashMap<String, Commit> = HashMap::new();
        let mut open: Vec<String> = heads.to_vec();
        while let Some(id) = open.pop() {
            if commits.contains_key(&id) {
                continue;
            }
            let commit = parse_commit(&view.reader.read(&id, Kind::Commit)?)?;
            open.extend(commit.parents.iter().cloned());
            commits.insert(id, commit);
        }

        // Parents first; among the commits that could be next, the oldest.
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut waiting: HashMap<&str, usize> = HashMap::new();
        let mut ready = BinaryHeap::new();
        for (id, commit) in &commits {
            if commit.parents.is_empty() {
                ready.push(Reverse((commit.time, id.as_str())));
            } else {
                waiting.insert(id, commit.parents.len());
            }
            for parent in &commit.parents {
                children.entry(parent).or_default().push(id);
            }
        }
        let mut history = Self::default();
        let nothing = Pending::default();
        while let Some(Reverse((_, id))) = ready.pop() {
            let node = history.node(view, &nothing, id, &commits[id])?;
            history.push(node);
            for child in children.get(id).into_iter().flatten() {
                if let Some(count) = waiting.get_mut(child) {
                    *count -= 1;
                    if *count == 0 {
                        ready.push(Reverse((commits[*child].time, child)));
                    }
                }
            }
        }
        Ok(history)
    }

    /// What a commit is, given that its parents are known.
    pub(super) fn node(
        &self,
        view: &View<'_>,
        pending: &Pending,
        id: &str,
        commit: &Commit,
    ) -> ServiceResult<Node> {
        let parents = commit
            .parents
            .iter()
            .map(|parent| {
                self.position(parent).ok_or_else(|| {
                    ServiceError::Integrity(format!("the parent {parent} of {id} is missing"))
                })
            })
            .collect::<ServiceResult<Vec<usize>>>()?;
        let files = view.statutes(&commit.tree, pending)?;
        let before = match parents.first() {
            Some(&first) => view.statutes(&self.nodes[first].tree, pending)?,
            None => Arc::default(),
        };

        let mut changes: BTreeMap<String, Option<Entry>> = before
            .keys()
            .filter(|statute| !files.contains_key(*statute))
            .map(|statute| (statute.clone(), None))
            .collect();
        for (statute_id, blob) in files.iter() {
            if before.get(statute_id) == Some(blob) {
                continue;
            }
            let content = match view.statute(blob, statute_id) {
                Ok(statute) => Ok(Box::new(StatuteVersion {
                    statute,
                    commit_hash: id.to_string(),
                    commit_message: commit.message.clone(),
                    author: commit.author.display(),
                    timestamp: commit.time,
                })),
                Err(err) => Err(Unreadable::new(statute_id, id, &err)),
            };
            let entry = Entry {
                blob: blob.clone(),
                content,
            };
            changes.insert(statute_id.clone(), Some(entry));
        }
        let introduced = changes
            .iter()
            .filter_map(|(statute, entry)| Some((statute, &entry.as_ref()?.blob)))
            .filter(|(statute, blob)| {
                parents[1.min(parents.len())..]
                    .iter()
                    .all(|&parent| self.state(parent, statute).map(|e| &e.blob) != Some(*blob))
            })
            .map(|(statute, _)| statute.clone())
            .collect();
        Ok(Node {
            id: id.to_string(),
            parents,
            tree: commit.tree.clone(),
            time: commit.time,
            changes,
            introduced,
        })
    }

    pub(super) fn push(&mut self, node: Node) {
        // Writing the same content twice in one second gives the same commit.
        if !self.index.contains_key(&node.id) {
            self.index.insert(node.id.clone(), self.nodes.len());
            self.nodes.push(node);
        }
    }

    pub(super) fn position(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    pub(super) fn at(&self, position: usize) -> &Node {
        &self.nodes[position]
    }

    pub(super) fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// A statute as of a commit.
    pub(super) fn state(&self, position: usize, statute_id: &str) -> Option<&Entry> {
        let mut at = Some(position);
        while let Some(position) = at {
            let node = &self.nodes[position];
            if let Some(change) = node.changes.get(statute_id) {
                return change.as_ref();
            }
            at = node.parents.first().copied();
        }
        None
    }

    /// All statutes as of a commit.
    pub(super) fn states(&self, position: usize) -> BTreeMap<&str, &Entry> {
        let mut seen: BTreeMap<&str, Option<&Entry>> = BTreeMap::new();
        let mut at = Some(position);
        while let Some(position) = at {
            let node = &self.nodes[position];
            for (statute, change) in &node.changes {
                seen.entry(statute).or_insert(change.as_ref());
            }
            at = node.parents.first().copied();
        }
        seen.into_iter()
            .filter_map(|(statute, entry)| Some((statute, entry?)))
            .collect()
    }

    /// A commit and everything before it, parents first.
    pub(super) fn ancestors(&self, position: usize) -> BTreeSet<usize> {
        let mut seen = BTreeSet::from([position]);
        let mut open = vec![position];
        while let Some(position) = open.pop() {
            for &parent in &self.nodes[position].parents {
                if seen.insert(parent) {
                    open.push(parent);
                }
            }
        }
        seen
    }

    /// The common ancestors that are not ancestors of another common one.
    pub(super) fn merge_bases(&self, a: usize, b: usize) -> Vec<usize> {
        let other = self.ancestors(b);
        let mut common: BTreeSet<usize> = self
            .ancestors(a)
            .into_iter()
            .filter(|position| other.contains(position))
            .collect();
        let mut best = Vec::new();
        // The last one in the order cannot be before any other.
        while let Some(position) = common.pop_last() {
            for ancestor in self.ancestors(position) {
                common.remove(&ancestor);
            }
            best.push(position);
        }
        best
    }

    /// The versions of a statute up to a commit, oldest first.
    pub(super) fn log(&self, position: usize, statute_id: &str) -> Vec<&StatuteVersion> {
        self.ancestors(position)
            .into_iter()
            .map(|position| &self.nodes[position])
            .filter(|node| node.introduced.contains(statute_id))
            .filter_map(|node| node.changes.get(statute_id)?.as_ref()?.version().ok())
            .collect()
    }
}
