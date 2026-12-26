//! Changing and merging the trees of commits.

use super::history::{View, is_plain_file};
use super::lfs::LfsPointer;
use super::objects::{
    Kind, MODE_FILE, MODE_TREE, STATUTE_DIR, TreeEntry, encode_tree, file_name, statute_id_of,
};
use super::store::Pending;
use crate::service_error::{ServiceError, ServiceResult};
use std::collections::{BTreeMap, BTreeSet};

/// The file in which Git LFS finds out which files it manages.
const ATTRIBUTES: &str = ".gitattributes";
const LFS_ATTRIBUTES: &str = " filter=lfs diff=lfs merge=lfs -text";
/// Deepest directory that is merged.
const MAX_DEPTH: usize = 64;

/// The new content of a statute file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NewFile {
    pub(super) blob: String,
    /// Whether the blob is a Git LFS pointer.
    pub(super) lfs: bool,
}

/// Statute id to its new file; `None` removes it.
pub(super) type FileChanges = BTreeMap<String, Option<NewFile>>;

fn lfs_line(statute_id: &str) -> String {
    format!("/{STATUTE_DIR}/{}{LFS_ATTRIBUTES}", file_name(statute_id))
}

/// The statute whose attributes a line sets, if this module wrote the line.
fn statute_of_line(line: &str) -> Option<String> {
    let path = line.strip_suffix(LFS_ATTRIBUTES)?;
    statute_id_of(path.strip_prefix(&format!("/{STATUTE_DIR}/"))?.as_bytes())
}

/// A link or a directory where a statute file belongs. Such an entry cannot
/// be replaced by a file without a decision about what it stands for.
fn check_statute_file(entry: &TreeEntry) -> ServiceResult<()> {
    if is_plain_file(entry) {
        return Ok(());
    }
    Err(ServiceError::unsupported(format!(
        "`{STATUTE_DIR}/{}`, which is not a file but has the name of a statute",
        String::from_utf8_lossy(&entry.name)
    )))
}

fn write_tree(entries: &[TreeEntry], pending: &mut Pending) -> ServiceResult<Option<String>> {
    if entries.is_empty() {
        return Ok(None);
    }
    Ok(Some(pending.add(Kind::Tree, encode_tree(entries)?)))
}

fn set(entries: &mut Vec<TreeEntry>, name: &str, mode: &str, id: Option<String>) {
    let at = entries
        .iter()
        .position(|entry| entry.name == name.as_bytes());
    match (at, id) {
        (Some(at), Some(id)) => entries[at].id = id,
        (Some(at), None) => {
            entries.remove(at);
        }
        (None, Some(id)) => entries.push(TreeEntry {
            mode: mode.to_string(),
            name: name.as_bytes().to_vec(),
            id,
        }),
        (None, None) => {}
    }
}

fn attributes_text(
    view: &View<'_>,
    root: &[TreeEntry],
    pending: &Pending,
) -> ServiceResult<Option<String>> {
    let Some(entry) = root
        .iter()
        .find(|entry| entry.name == ATTRIBUTES.as_bytes())
    else {
        return Ok(None);
    };
    if !is_plain_file(entry) {
        return Err(ServiceError::unsupported(format!(
            "a repository whose {ATTRIBUTES} is not a file"
        )));
    }
    let new = pending.0.iter().find(|(id, _, _)| *id == entry.id);
    let content = match new {
        Some((_, _, content)) => content.clone(),
        None => view.reader.read(&entry.id, Kind::Blob)?.to_vec(),
    };
    String::from_utf8(content)
        .map(Some)
        .map_err(|_| ServiceError::unsupported(format!("a {ATTRIBUTES} that is not UTF-8")))
}

/// Applies changes of statute files to a root tree and returns the id of the
/// new one. Everything else in the tree stays as it is, except for the lines
/// that tell Git LFS about the changed files.
pub(super) fn change_statutes(
    view: &View<'_>,
    root: Option<&str>,
    changes: &FileChanges,
    pending: &mut Pending,
) -> ServiceResult<String> {
    let mut entries = match root {
        Some(root) => view.tree(root, pending)?,
        None => Vec::new(),
    };
    let directory = entries
        .iter()
        .find(|entry| entry.name == STATUTE_DIR.as_bytes());
    let mut files = match directory {
        Some(entry) if entry.is_tree() => view.tree(&entry.id, pending)?,
        Some(_) => {
            return Err(ServiceError::invalid(format!(
                "`{STATUTE_DIR}` is a file in this repository, not the directory of the statutes"
            )));
        }
        None => Vec::new(),
    };
    for (statute, change) in changes {
        let name = file_name(statute);
        if let Some(entry) = files.iter().find(|entry| entry.name == name.as_bytes()) {
            check_statute_file(entry)?;
        }
        let id = change.as_ref().map(|file| file.blob.clone());
        set(&mut files, &name, MODE_FILE, id);
    }
    let files = write_tree(&files, pending)?;
    set(&mut entries, STATUTE_DIR, MODE_TREE, files);

    let before = attributes_text(view, &entries, pending)?;
    let managed: BTreeSet<String> = before
        .iter()
        .flat_map(|text| text.lines())
        .filter_map(statute_of_line)
        .collect();
    let differs = changes.iter().any(|(statute, change)| {
        managed.contains(statute) != change.as_ref().is_some_and(|file| file.lfs)
    });
    if differs {
        let mut text: String = before
            .iter()
            .flat_map(|text| text.lines())
            .filter(|line| statute_of_line(line).is_none_or(|id| !changes.contains_key(&id)))
            .map(|line| format!("{line}\n"))
            .collect();
        for (statute, _) in changes
            .iter()
            .filter(|(_, change)| change.as_ref().is_some_and(|file| file.lfs))
        {
            text.push_str(&lfs_line(statute));
            text.push('\n');
        }
        let blob = (!text.is_empty()).then(|| pending.add(Kind::Blob, text.into_bytes()));
        set(&mut entries, ATTRIBUTES, MODE_FILE, blob);
    }
    // An empty root tree is a valid object, unlike an empty subdirectory.
    Ok(match write_tree(&entries, pending)? {
        Some(id) => id,
        None => pending.add(Kind::Tree, Vec::new()),
    })
}

/// Which side a conflict between files goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Ours,
    Theirs,
}

/// Merges everything in a repository that is not a statute file. The statute
/// files, and the lines about them for Git LFS, are those of `ours`.
pub(super) struct FileMerge<'a> {
    pub(super) view: &'a View<'a>,
    /// `None` leaves conflicts open.
    pub(super) prefer: Option<Side>,
    /// Paths that both sides changed differently.
    pub(super) conflicts: Vec<String>,
}

impl FileMerge<'_> {
    /// The root tree of the result; `None` when it is empty.
    pub(super) fn roots(
        &mut self,
        base: Option<&str>,
        ours: &str,
        theirs: &str,
        pending: &mut Pending,
    ) -> ServiceResult<Option<String>> {
        self.directory("", 0, [base, Some(ours), Some(theirs)], pending)
    }

    fn directory(
        &mut self,
        path: &str,
        depth: usize,
        trees: [Option<&str>; 3],
        pending: &mut Pending,
    ) -> ServiceResult<Option<String>> {
        if depth > MAX_DEPTH {
            return Err(ServiceError::unsupported(format!(
                "directories nested deeper than {MAX_DEPTH}"
            )));
        }
        let mut names: BTreeMap<Vec<u8>, [Option<TreeEntry>; 3]> = BTreeMap::new();
        for (side, tree) in trees.into_iter().enumerate() {
            let Some(tree) = tree else { continue };
            for entry in self.view.tree(tree, pending)? {
                let sides = names.entry(entry.name.clone()).or_default();
                sides[side] = Some(entry);
            }
        }
        let mut merged = Vec::new();
        for (name, [base, ours, theirs]) in names {
            let shown = format!("{path}{}", String::from_utf8_lossy(&name));
            let is_statute = path == format!("{STATUTE_DIR}/") && statute_id_of(&name).is_some();
            if is_statute {
                for entry in [&base, &ours, &theirs].into_iter().flatten() {
                    check_statute_file(entry)?;
                }
                merged.extend(ours);
                continue;
            }
            if shown == ATTRIBUTES {
                merged.extend(self.attributes([base, ours, theirs], pending)?);
                continue;
            }
            let all_trees = [&ours, &theirs]
                .into_iter()
                .chain(base.is_some().then_some(&base))
                .flatten()
                .all(TreeEntry::is_tree);
            // The directory of the statutes always differs in the statutes.
            let must_descend = shown == STATUTE_DIR && all_trees;
            if !must_descend {
                if ours == theirs || base == theirs {
                    merged.extend(ours);
                    continue;
                }
                if base == ours {
                    merged.extend(theirs);
                    continue;
                }
            }
            if all_trees && (must_descend || (ours.is_some() && theirs.is_some())) {
                let id = |entry: &Option<TreeEntry>| entry.as_ref().map(|entry| entry.id.clone());
                let (b, o, t) = (id(&base), id(&ours), id(&theirs));
                let tree = self.directory(
                    &format!("{shown}/"),
                    depth + 1,
                    [b.as_deref(), o.as_deref(), t.as_deref()],
                    pending,
                )?;
                merged.extend(tree.map(|id| TreeEntry {
                    mode: MODE_TREE.to_string(),
                    name,
                    id,
                }));
                continue;
            }
            self.conflicts.push(shown);
            merged.extend(match self.prefer {
                Some(Side::Theirs) => theirs,
                _ => ours,
            });
        }
        write_tree(&merged, pending)
    }

    fn attributes(
        &mut self,
        sides: [Option<TreeEntry>; 3],
        pending: &mut Pending,
    ) -> ServiceResult<Option<TreeEntry>> {
        let mut texts = [const { String::new() }; 3];
        for (text, side) in texts.iter_mut().zip(&sides) {
            *text = attributes_text(self.view, side.as_slice(), pending)?.unwrap_or_default();
        }
        let foreign = |text: &str| -> String {
            text.lines()
                .filter(|line| statute_of_line(line).is_none())
                .map(|line| format!("{line}\n"))
                .collect()
        };
        let [base, ours, theirs] = texts.each_ref().map(|text| foreign(text));
        if ours == theirs || base == theirs {
            // Nothing to take over: the file stays as it is, to the byte.
            let [_, kept, _] = sides;
            return Ok(kept);
        }
        let mut text = if base == ours {
            theirs
        } else {
            self.conflicts.push(ATTRIBUTES.to_string());
            match self.prefer {
                Some(Side::Theirs) => theirs,
                _ => ours,
            }
        };
        for line in texts[1].lines().filter(|l| statute_of_line(l).is_some()) {
            text.push_str(line);
            text.push('\n');
        }
        if text.is_empty() {
            return Ok(None);
        }
        Ok(Some(TreeEntry {
            mode: MODE_FILE.to_string(),
            name: ATTRIBUTES.as_bytes().to_vec(),
            id: pending.add(Kind::Blob, text.into_bytes()),
        }))
    }
}

/// The file for a blob that is in the repository already.
pub(super) fn existing_file(view: &View<'_>, blob: &str) -> ServiceResult<NewFile> {
    let content = view.reader.read(blob, Kind::Blob)?;
    Ok(NewFile {
        blob: blob.to_string(),
        lfs: LfsPointer::is_pointer(&content),
    })
}
