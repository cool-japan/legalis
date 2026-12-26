//! Where the objects and branches of a repository are.

use super::lfs::LfsPointer;
use super::objects::{Kind, Person, TreeEntry, object_id, parse_tree};
use crate::service_error::{ServiceError, ServiceResult};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::Arc;

#[cfg(feature = "git")]
use super::disk::Disk;

/// The object database.
#[derive(Debug, Clone)]
pub(super) enum Store {
    /// Objects by id, gone with the repository value.
    Memory(HashMap<String, (Kind, Arc<[u8]>)>),
    #[cfg(feature = "git")]
    Disk(Disk),
}

/// Reading objects, with one opened repository for many reads.
pub(super) enum Reader<'a> {
    Memory(&'a HashMap<String, (Kind, Arc<[u8]>)>),
    #[cfg(feature = "git")]
    Disk(Box<super::disk::Opened>),
}

/// Objects that belong to one change, in the order in which they are written:
/// an object after those it refers to.
#[derive(Default)]
pub(super) struct Pending(pub(super) Vec<(String, Kind, Vec<u8>)>);

impl Pending {
    /// Adds an object and returns its id.
    pub(super) fn add(&mut self, kind: Kind, content: Vec<u8>) -> String {
        let id = object_id(kind, &content);
        self.0.push((id.clone(), kind, content));
        id
    }
}

/// Moves a branch from one commit to another. Only a repository on disk reads
/// it.
#[cfg_attr(not(feature = "git"), allow(dead_code))]
pub(super) struct BranchUpdate<'a> {
    pub(super) branch: &'a str,
    /// The commit the branch has to be at; `None`: it must not exist.
    pub(super) from: Option<&'a str>,
    pub(super) to: &'a str,
    pub(super) who: &'a Person,
    pub(super) when: DateTime<Utc>,
    pub(super) log: String,
}

impl Store {
    pub(super) fn reader(&self) -> ServiceResult<Reader<'_>> {
        Ok(match self {
            Self::Memory(objects) => Reader::Memory(objects),
            #[cfg(feature = "git")]
            Self::Disk(disk) => Reader::Disk(Box::new(disk.open()?)),
        })
    }

    /// Whether [`Self::write`] would refuse to move this branch because
    /// someone has it checked out.
    pub(super) fn check_writable(&self, branch: &str) -> ServiceResult<()> {
        match self {
            Self::Memory(_) => {
                let _ = branch;
                Ok(())
            }
            #[cfg(feature = "git")]
            Self::Disk(disk) => disk.open()?.check_not_checked_out(branch),
        }
    }

    /// Writes the objects, then moves the branch.
    pub(super) fn write(
        &mut self,
        pending: Pending,
        update: &BranchUpdate<'_>,
    ) -> ServiceResult<()> {
        match self {
            Self::Memory(objects) => {
                let _ = update;
                for (id, kind, content) in pending.0 {
                    objects.insert(id, (kind, content.into()));
                }
                Ok(())
            }
            #[cfg(feature = "git")]
            Self::Disk(disk) => disk.open()?.write(&pending, update),
        }
    }

    /// Keeps the content of a Git LFS object where Git LFS looks for it.
    pub(super) fn write_lfs(&self, pointer: &LfsPointer, content: &[u8]) -> ServiceResult<()> {
        match self {
            Self::Memory(_) => {
                let _ = (pointer, content);
                Ok(())
            }
            #[cfg(feature = "git")]
            Self::Disk(disk) => disk.open()?.write_lfs(pointer, content),
        }
    }
}

impl Reader<'_> {
    /// The content of an object of the given kind.
    pub(super) fn read(&self, id: &str, kind: Kind) -> ServiceResult<Arc<[u8]>> {
        match self {
            Self::Memory(objects) => match objects.get(id) {
                Some((found, content)) if *found == kind => Ok(Arc::clone(content)),
                _ => Err(ServiceError::Integrity(format!(
                    "there is no {} {id}",
                    kind.name()
                ))),
            },
            #[cfg(feature = "git")]
            Self::Disk(opened) => opened.read(id, kind),
        }
    }

    pub(super) fn read_tree(&self, id: &str) -> ServiceResult<Vec<TreeEntry>> {
        parse_tree(&self.read(id, Kind::Tree)?)
    }

    /// The local copy of a Git LFS object, if there is one.
    pub(super) fn read_lfs(&self, pointer: &LfsPointer) -> ServiceResult<Option<Vec<u8>>> {
        match self {
            Self::Memory(_) => {
                let _ = pointer;
                Ok(None)
            }
            #[cfg(feature = "git")]
            Self::Disk(opened) => opened.read_lfs(pointer),
        }
    }
}
