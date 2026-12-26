//! The Git object model as far as a repository of statutes needs it: blobs,
//! trees and commits, their ids, and the names of files, branches and people.
//!
//! The formats are those of Git's own documentation (`gitformat-loose`,
//! `git-check-ref-format`, "Git Internals - Git Objects" in Pro Git). An
//! object id is the SHA-1 of `<kind> <length>\0<content>`; it identifies
//! content as Git does and is not a protection against forgery.

use crate::service_error::{ServiceError, ServiceResult};
use crate::vcs::git::STATUTE_SUFFIX;
use chrono::{DateTime, Utc};
use legalis_core::Statute;
use legalis_crypto::hash::legacy::{LegacyHashAlgorithm, LegacyHasher};
use serde_json::Value;

/// The directory that holds the statutes.
pub(super) const STATUTE_DIR: &str = "statutes";
/// Largest object that is read or written.
pub(super) const MAX_OBJECT_BYTES: u64 = 64 * 1024 * 1024;
/// Length of an object id in hexadecimal.
const ID_LEN: usize = 40;
/// Mode of a directory entry.
pub(super) const MODE_TREE: &str = "40000";
/// Mode of a file entry.
pub(super) const MODE_FILE: &str = "100644";

fn corrupt(what: impl std::fmt::Display) -> ServiceError {
    ServiceError::Integrity(format!("Git object: {what}"))
}

/// The kind of an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Blob,
    Tree,
    Commit,
}

impl Kind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Blob => "blob",
            Self::Tree => "tree",
            Self::Commit => "commit",
        }
    }
}

/// The id of an object.
pub(super) fn object_id(kind: Kind, content: &[u8]) -> String {
    let mut hasher = LegacyHasher::new(LegacyHashAlgorithm::Sha1);
    hasher.update(format!("{} {}\0", kind.name(), content.len()).as_bytes());
    hasher.update(content);
    legalis_crypto::encoding::hex_encode(hasher.finalize().as_bytes())
}

fn is_id(text: &str) -> bool {
    text.len() == ID_LEN
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// An entry of a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TreeEntry {
    pub(super) mode: String,
    pub(super) name: Vec<u8>,
    pub(super) id: String,
}

impl TreeEntry {
    pub(super) fn is_tree(&self) -> bool {
        self.mode == MODE_TREE
    }

    /// Git sorts a directory as if its name ended with a slash.
    fn sort_key(&self) -> Vec<u8> {
        let mut key = self.name.clone();
        if self.is_tree() {
            key.push(b'/');
        }
        key
    }
}

/// The content of a tree object. The entries may be in any order.
pub(super) fn encode_tree(entries: &[TreeEntry]) -> ServiceResult<Vec<u8>> {
    let mut sorted: Vec<&TreeEntry> = entries.iter().collect();
    sorted.sort_by_key(|entry| entry.sort_key());
    let mut content = Vec::new();
    for entry in sorted {
        content.extend_from_slice(entry.mode.as_bytes());
        content.push(b' ');
        content.extend_from_slice(&entry.name);
        content.push(0);
        content.extend_from_slice(
            &legalis_crypto::encoding::hex_decode(&entry.id).map_err(ServiceError::from)?,
        );
    }
    Ok(content)
}

/// The entries of a tree object.
pub(super) fn parse_tree(mut content: &[u8]) -> ServiceResult<Vec<TreeEntry>> {
    let mut entries = Vec::new();
    while !content.is_empty() {
        let space = content
            .iter()
            .position(|&b| b == b' ')
            .ok_or_else(|| corrupt("tree entry without a mode"))?;
        let mode = std::str::from_utf8(&content[..space])
            .ok()
            .filter(|mode| !mode.is_empty() && mode.bytes().all(|b| (b'0'..=b'7').contains(&b)))
            .ok_or_else(|| corrupt("tree entry with a malformed mode"))?;
        let rest = &content[space + 1..];
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .filter(|&end| end > 0)
            .ok_or_else(|| corrupt("tree entry without a name"))?;
        let (id, next) = rest[end + 1..]
            .split_at_checked(ID_LEN / 2)
            .ok_or_else(|| corrupt("tree entry without an id"))?;
        entries.push(TreeEntry {
            // Old versions of Git wrote directories with a leading zero.
            mode: mode.trim_start_matches('0').to_string(),
            name: rest[..end].to_vec(),
            id: legalis_crypto::encoding::hex_encode(id),
        });
        content = next;
    }
    Ok(entries)
}

/// A person as Git writes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Person {
    pub(super) name: String,
    pub(super) email: String,
}

impl Person {
    /// Reads `Name <address>` or a bare name, which gets an empty address.
    pub(super) fn parse(text: &str) -> ServiceResult<Self> {
        let trimmed = text.trim();
        let (name, email) = match trimmed.strip_suffix('>').and_then(|t| t.split_once('<')) {
            Some((name, email)) => (name.trim(), email.trim()),
            None => (trimmed, ""),
        };
        let forbidden = |c: char| matches!(c, '<' | '>') || c.is_control();
        if name.is_empty() || name.contains(forbidden) || email.contains(forbidden) {
            return Err(ServiceError::invalid(format!(
                "{text:?} is not an author: expected `Name` or `Name <address>`"
            )));
        }
        Ok(Self {
            name: name.to_string(),
            email: email.to_string(),
        })
    }

    /// The form that [`Self::parse`] reads.
    pub(super) fn display(&self) -> String {
        if self.email.is_empty() {
            self.name.clone()
        } else {
            format!("{} <{}>", self.name, self.email)
        }
    }
}

/// The parts of a commit that this module reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Commit {
    pub(super) tree: String,
    pub(super) parents: Vec<String>,
    pub(super) author: Person,
    /// When it was committed, in whole seconds.
    pub(super) time: DateTime<Utc>,
    pub(super) message: String,
}

/// The content of a commit object. Author and committer are the same person.
pub(super) fn encode_commit(commit: &Commit) -> ServiceResult<Vec<u8>> {
    if commit.message.contains('\0') {
        return Err(ServiceError::invalid(
            "a commit message cannot contain a NUL character",
        ));
    }
    let seconds = commit.time.timestamp();
    if seconds < 0 {
        return Err(ServiceError::invalid(
            "a commit cannot be dated before 1970",
        ));
    }
    let mut text = format!("tree {}\n", commit.tree);
    for parent in &commit.parents {
        text.push_str(&format!("parent {parent}\n"));
    }
    for role in ["author", "committer"] {
        text.push_str(&format!(
            "{role} {} <{}> {seconds} +0000\n",
            commit.author.name, commit.author.email
        ));
    }
    text.push('\n');
    text.push_str(&commit.message);
    if !commit.message.is_empty() && !commit.message.ends_with('\n') {
        text.push('\n');
    }
    Ok(text.into_bytes())
}

/// Reads a commit object. Headers this module has no use for (signatures,
/// encodings) are skipped; text that is not UTF-8 is read with replacement
/// characters.
pub(super) fn parse_commit(content: &[u8]) -> ServiceResult<Commit> {
    let text = String::from_utf8_lossy(content);
    let (headers, message) = text
        .split_once("\n\n")
        .or_else(|| text.strip_suffix('\n').map(|headers| (headers, "")))
        .ok_or_else(|| corrupt("commit without a message"))?;
    let (mut tree, mut parents, mut author, mut time) = (None, Vec::new(), None, None);
    for line in headers.lines() {
        // Continuation lines start with a space and match none of these.
        match line.split_once(' ') {
            Some(("tree", id)) if tree.is_none() && is_id(id) => tree = Some(id.to_string()),
            Some(("parent", id)) if is_id(id) => parents.push(id.to_string()),
            Some(("tree" | "parent", _)) => {
                return Err(corrupt("commit with a malformed reference"));
            }
            Some(("author", person)) if author.is_none() => author = Some(signature(person)?.0),
            Some(("committer", person)) if time.is_none() => time = Some(signature(person)?.1),
            _ => {}
        }
    }
    match (tree, author, time) {
        (Some(tree), Some(author), Some(time)) => Ok(Commit {
            tree,
            parents,
            author,
            time,
            message: message.strip_suffix('\n').unwrap_or(message).to_string(),
        }),
        _ => Err(corrupt("commit without tree, author or committer")),
    }
}

/// Splits `Name <address> <seconds> <zone>`.
fn signature(text: &str) -> ServiceResult<(Person, DateTime<Utc>)> {
    let malformed = || corrupt("commit with a malformed author or committer");
    let (name, rest) = text.split_once('<').ok_or_else(malformed)?;
    let (email, when) = rest.rsplit_once('>').ok_or_else(malformed)?;
    let time = when
        .split_whitespace()
        .next()
        .and_then(|seconds| seconds.parse().ok())
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        .ok_or_else(malformed)?;
    Ok((
        Person {
            name: name.trim().to_string(),
            email: email.trim().to_string(),
        },
        time,
    ))
}

/// Checks a branch name by the rules of `git check-ref-format --branch`.
pub(super) fn check_branch_name(name: &str) -> ServiceResult<()> {
    let bad_char = |c: char| {
        c.is_ascii_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    };
    let bad_part = |part: &str| part.is_empty() || part.starts_with('.') || part.ends_with(".lock");
    if name.starts_with('-')
        || name.ends_with('.')
        || name == "HEAD"
        || name.contains("..")
        || name.contains("@{")
        || name.contains(bad_char)
        || name.split('/').any(bad_part)
    {
        return Err(ServiceError::invalid(format!(
            "{name:?} is not a valid branch name"
        )));
    }
    Ok(())
}

/// The file name of a statute. Different ids have different names: letters,
/// digits, `-`, `_` and `.` (except at the start) stand for themselves, every
/// other byte is written as `%XX`.
pub(super) fn file_name(statute_id: &str) -> String {
    let mut name = String::with_capacity(statute_id.len() + STATUTE_SUFFIX.len());
    for (at, byte) in statute_id.bytes().enumerate() {
        let plain =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') || (byte == b'.' && at > 0);
        if plain {
            name.push(char::from(byte));
        } else {
            name.push_str(&format!("%{byte:02X}"));
        }
    }
    name.push_str(STATUTE_SUFFIX);
    name
}

/// The statute id behind a file name, if [`file_name`] can have written it.
pub(super) fn statute_id_of(name: &[u8]) -> Option<String> {
    let stem = std::str::from_utf8(name)
        .ok()?
        .strip_suffix(STATUTE_SUFFIX)?;
    let mut bytes = Vec::with_capacity(stem.len());
    let mut rest = stem.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'%' {
            let (digits, tail) = tail.split_at_checked(2)?;
            bytes.push(u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?);
            rest = tail;
        } else {
            bytes.push(first);
            rest = tail;
        }
    }
    let id = String::from_utf8(bytes).ok()?;
    (!id.is_empty() && file_name(&id).as_bytes() == name).then_some(id)
}

fn sorted(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

/// The file content of a statute: JSON with sorted keys, one value per line,
/// so that equal statutes give equal bytes and `git diff` is readable. Also
/// returns the statute as it will be read back.
pub(super) fn encode_statute(statute: &Statute) -> ServiceResult<(Vec<u8>, Statute)> {
    if statute.id.is_empty() {
        return Err(ServiceError::invalid("a statute without an id has no file"));
    }
    let exceptions = statute.exceptions.iter().map(|e| &e.condition);
    for condition in statute.preconditions.iter().chain(exceptions) {
        condition
            .check_nesting()
            .map_err(|err| ServiceError::invalid(err.to_string()))?;
    }
    let unwritable = |err: serde_json::Error| {
        ServiceError::invalid(format!("statute {:?} cannot be stored: {err}", statute.id))
    };
    let value = sorted(serde_json::to_value(statute).map_err(unwritable)?);
    let mut content = serde_json::to_vec_pretty(&value).map_err(unwritable)?;
    content.push(b'\n');
    let read_back = serde_json::from_slice(&content).map_err(unwritable)?;
    Ok((content, read_back))
}

/// Reads the content of a statute file with the given statute id.
pub(super) fn parse_statute(content: &[u8], id: &str) -> Result<Statute, String> {
    let statute: Statute =
        serde_json::from_slice(content).map_err(|err| format!("not a statute: {err}"))?;
    if statute.id != id {
        return Err(format!("the file holds the statute {:?}", statute.id));
    }
    Ok(statute)
}
