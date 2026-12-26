//! A Git repository on disk, through gitoxide.
//!
//! The repository is opened for each operation, always at exactly the given
//! path (never a parent directory) and without the configuration of the user
//! or the system and without environment variables.

use super::lfs::LfsPointer;
use super::objects::{Kind, MAX_OBJECT_BYTES, Person};
use super::store::{BranchUpdate, Pending};
use crate::service_error::{ServiceError, ServiceResult};
use chrono::{DateTime, Utc};
use gix::bstr::ByteSlice;
use gix::objs::Write as _;
use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog};
use gix::refs::{FullName, Target};
use std::fmt::Display;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn io(what: &str) -> impl Fn(std::io::Error) -> ServiceError + '_ {
    move |err| ServiceError::Persistence(format!("{what}: {err}"))
}

fn unreadable<E: Display>(what: &str) -> impl Fn(E) -> ServiceError + '_ {
    move |err| ServiceError::Integrity(format!("{what}: {err:#}"))
}

fn options() -> gix::open::Options {
    gix::open::Options::isolated().bail_if_untrusted(true)
}

/// The location of a repository.
#[derive(Debug, Clone)]
pub(super) struct Disk {
    path: PathBuf,
}

/// A branch as it is on disk.
pub(super) struct DiskBranch {
    pub(super) name: String,
    pub(super) head: String,
    pub(super) description: Option<String>,
    /// From the log of the branch, if it has one.
    pub(super) created_at: Option<DateTime<Utc>>,
}

/// An opened repository.
pub(super) struct Opened {
    repo: gix::Repository,
}

impl Disk {
    /// Creates a bare repository whose `HEAD` is the branch `main`.
    pub(super) fn init(path: &Path) -> ServiceResult<Self> {
        gix::ThreadSafeRepository::init_opts(
            path,
            gix::create::Kind::Bare,
            gix::create::Options::default(),
            options(),
        )
        .map_err(|err| {
            ServiceError::Persistence(format!(
                "no Git repository could be created at {}: {err:#}",
                path.display()
            ))
        })?;
        keep_logs(&path.join("config"))?;
        Self::at(path)
    }

    /// Checks that there is a repository at a path.
    pub(super) fn at(path: &Path) -> ServiceResult<Self> {
        let disk = Self {
            path: path.to_path_buf(),
        };
        disk.open()?;
        Ok(disk)
    }

    pub(super) fn open(&self) -> ServiceResult<Opened> {
        let repo = options().open(&self.path).map_err(|err| {
            ServiceError::invalid(format!(
                "{} cannot be opened as a Git repository: {err:#}",
                self.path.display()
            ))
        })?;
        if repo.object_hash() != gix::hash::Kind::Sha1 {
            return Err(ServiceError::unsupported(
                "Git repositories with SHA-256 object ids",
            ));
        }
        Ok(Opened { repo })
    }
}

/// Turns the logs of the branches on, which Git leaves out in a bare
/// repository: they tell when a branch was made and where it has been.
fn keep_logs(config: &Path) -> ServiceResult<()> {
    let what = "configuration of the new repository";
    let mut file =
        gix::config::File::from_path_no_includes(config.to_path_buf(), gix::config::Source::Local)
            .map_err(unreadable(what))?;
    file.set_raw_value("core.logallrefupdates", "true")
        .map_err(unreadable(what))?;
    std::fs::write(config, file.to_bstring()).map_err(io(what))
}

fn full_name(branch: &str) -> ServiceResult<FullName> {
    format!("refs/heads/{branch}")
        .try_into()
        .map_err(|_| ServiceError::invalid(format!("{branch:?} is not a valid branch name")))
}

fn parse_id(id: &str) -> ServiceResult<gix::ObjectId> {
    gix::ObjectId::from_hex(id.as_bytes()).map_err(unreadable("object id"))
}

fn gix_kind(kind: Kind) -> gix::objs::Kind {
    match kind {
        Kind::Blob => gix::objs::Kind::Blob,
        Kind::Tree => gix::objs::Kind::Tree,
        Kind::Commit => gix::objs::Kind::Commit,
    }
}

impl Opened {
    pub(super) fn read(&self, id: &str, kind: Kind) -> ServiceResult<Arc<[u8]>> {
        let what = format!("{} {id}", kind.name());
        let oid = parse_id(id)?;
        let header = self.repo.find_header(oid).map_err(unreadable(&what))?;
        if header.kind() != gix_kind(kind) {
            return Err(ServiceError::Integrity(format!(
                "{what} is a {}",
                header.kind()
            )));
        }
        if header.size() > MAX_OBJECT_BYTES {
            return Err(ServiceError::invalid(format!(
                "{what} has {} bytes, at most {MAX_OBJECT_BYTES} are read",
                header.size()
            )));
        }
        let object = self.repo.find_object(oid).map_err(unreadable(&what))?;
        // The object database does not compare content and id when it reads.
        if super::objects::object_id(kind, &object.data) != id {
            return Err(ServiceError::Integrity(format!(
                "the content of {what} does not have this id"
            )));
        }
        Ok(object.data.as_slice().into())
    }

    /// The branch `HEAD` names, if it names one.
    pub(super) fn head_branch(&self) -> ServiceResult<Option<String>> {
        let name = self.repo.head_name().map_err(unreadable("HEAD"))?;
        Ok(name.and_then(|name| branch_of(name.as_bstr())))
    }

    pub(super) fn branches(&self) -> ServiceResult<Vec<DiskBranch>> {
        let what = "branches";
        let references = self.repo.references().map_err(unreadable(what))?;
        let mut branches = Vec::new();
        for reference in references.local_branches().map_err(unreadable(what))? {
            let mut reference = reference.map_err(unreadable(what))?;
            let Some(name) = branch_of(reference.name().as_bstr()) else {
                return Err(ServiceError::unsupported(format!(
                    "the branch {}, whose name is not UTF-8",
                    reference.name().as_bstr()
                )));
            };
            let head = reference.peel_to_id().map_err(unreadable(&name))?;
            let mut log = reference.log_iter();
            let created_at = log
                .all()
                .ok()
                .flatten()
                .and_then(|mut lines| lines.next()?.ok())
                .and_then(|line| line.signature.time().ok())
                .and_then(|time| DateTime::from_timestamp(time.seconds, 0));
            let description = self
                .repo
                .config_snapshot()
                .string(format!("branch.{name}.description").as_str())
                .map(|text| text.to_str_lossy().trim_end().to_string());
            branches.push(DiskBranch {
                head: head.to_string(),
                name,
                description,
                created_at,
            });
        }
        Ok(branches)
    }

    /// Refuses a branch that a working tree has checked out: its files and
    /// its index would silently be those of the former commit.
    pub(super) fn check_not_checked_out(&self, branch: &str) -> ServiceResult<()> {
        let what = "working trees";
        let refuse = || {
            Err(ServiceError::Refused(format!(
                "the branch {branch:?} is checked out in a working tree of {}; commit to another \
                 branch and merge it with Git, or use a bare repository",
                self.repo.git_dir().display()
            )))
        };
        let has = |repo: &gix::Repository| -> ServiceResult<bool> {
            let head = repo.head_name().map_err(unreadable("HEAD"))?;
            Ok(head.and_then(|name| branch_of(name.as_bstr())).as_deref() == Some(branch))
        };
        let main = self.repo.main_repo().map_err(unreadable(what))?;
        if !main.is_bare() && has(&main)? {
            return refuse();
        }
        for tree in self.repo.worktrees().map_err(unreadable(what))? {
            // Read as a file: the working tree itself may be gone or on a
            // drive that is not there, and its branch is still taken.
            let head = std::fs::read_to_string(tree.git_dir().join("HEAD"))
                .map_err(io("HEAD of a linked working tree"))?;
            let taken = head
                .trim_end()
                .strip_prefix("ref:")
                .and_then(|name| name.trim_start().strip_prefix("refs/heads/"));
            if taken == Some(branch) {
                return refuse();
            }
        }
        Ok(())
    }

    fn tip(&self, name: &FullName) -> ServiceResult<Option<String>> {
        let found = self
            .repo
            .try_find_reference(name.as_ref())
            .map_err(unreadable("branch"))?;
        Ok(match found {
            Some(mut reference) => Some(
                reference
                    .peel_to_id()
                    .map_err(unreadable("branch"))?
                    .to_string(),
            ),
            None => None,
        })
    }

    pub(super) fn write(&self, pending: &Pending, update: &BranchUpdate<'_>) -> ServiceResult<()> {
        self.check_not_checked_out(update.branch)?;
        for (id, kind, content) in &pending.0 {
            if self.repo.has_object(parse_id(id)?) {
                continue;
            }
            let written = self
                .repo
                .objects
                .write_buf(gix_kind(*kind), content)
                .map_err(|err| {
                    ServiceError::Persistence(format!("{} {id}: {err:#}", kind.name()))
                })?;
            if written != parse_id(id)? {
                return Err(ServiceError::Internal(format!(
                    "gitoxide gives {written} for the {} {id}",
                    kind.name()
                )));
            }
        }

        let name = full_name(update.branch)?;
        let moved = |found: Option<String>| {
            ServiceError::Refused(format!(
                "the branch {:?} is at {} and not at {} any more: someone else committed; \
                 refresh the repository and commit again",
                update.branch,
                found.as_deref().unwrap_or("no commit"),
                update.from.unwrap_or("no commit"),
            ))
        };
        let expected = match update.from {
            Some(id) => PreviousValue::MustExistAndMatch(Target::Object(parse_id(id)?)),
            None => PreviousValue::MustNotExist,
        };
        let edit = RefEdit {
            change: Change::Update {
                log: LogChange {
                    mode: RefLog::AndReference,
                    // Whether there is a log is for the repository to say.
                    force_create_reflog: false,
                    message: update.log.as_str().into(),
                },
                expected,
                new: Target::Object(parse_id(update.to)?),
            },
            name: name.clone(),
            deref: false,
        };
        let Person { name: who, email } = update.who;
        let time = format!("{} +0000", update.when.timestamp());
        let committer = gix::actor::SignatureRef {
            name: who.as_str().into(),
            email: email.as_str().into(),
            time: &time,
        };
        match self.repo.edit_references_as([edit], Some(committer)) {
            Ok(_) => Ok(()),
            Err(err) => {
                // Taking the lock or the comparison failed, or the last step.
                let found = self.tip(&name)?;
                if found.as_deref() == Some(update.to) {
                    Ok(())
                } else if found.as_deref() != update.from {
                    Err(moved(found))
                } else {
                    Err(ServiceError::Persistence(format!(
                        "the branch {:?} could not be moved: {err:#}",
                        update.branch
                    )))
                }
            }
        }
    }

    /// `lfs/objects/ab/cd/abcd...`, where Git LFS keeps its objects.
    fn lfs_path(&self, pointer: &LfsPointer) -> PathBuf {
        let oid = pointer.oid();
        self.repo
            .common_dir()
            .join("lfs")
            .join("objects")
            .join(&oid[..2])
            .join(&oid[2..4])
            .join(oid)
    }

    pub(super) fn read_lfs(&self, pointer: &LfsPointer) -> ServiceResult<Option<Vec<u8>>> {
        let path = self.lfs_path(pointer);
        match std::fs::metadata(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(io("Git LFS object")(err)),
            Ok(found) if found.len() != pointer.size() => {
                return Err(ServiceError::Integrity(format!(
                    "the local copy of the Git LFS object {} has {} bytes instead of {}",
                    pointer.oid(),
                    found.len(),
                    pointer.size()
                )));
            }
            Ok(_) => {}
        }
        let content = std::fs::read(&path).map_err(io("Git LFS object"))?;
        pointer.check(&content)?;
        Ok(Some(content))
    }

    pub(super) fn write_lfs(&self, pointer: &LfsPointer, content: &[u8]) -> ServiceResult<()> {
        let path = self.lfs_path(pointer);
        if path.exists() {
            return Ok(());
        }
        let fail = io("Git LFS object");
        let directory = path
            .parent()
            .ok_or_else(|| ServiceError::Internal("Git LFS path without a parent".to_string()))?;
        std::fs::create_dir_all(directory).map_err(&fail)?;
        // Written beside its place and renamed, so that nobody sees half.
        let temporary = directory.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
        let written = std::fs::File::create_new(&temporary)
            .and_then(|mut file| {
                file.write_all(content)?;
                file.sync_all()
            })
            .and_then(|()| std::fs::rename(&temporary, &path));
        if written.is_err() {
            // Best effort: the error of the write is the one that counts.
            let _ = std::fs::remove_file(&temporary);
        }
        written.map_err(&fail)
    }
}

fn branch_of(name: &gix::bstr::BStr) -> Option<String> {
    let name = name.to_str().ok()?;
    name.strip_prefix("refs/heads/").map(str::to_string)
}
