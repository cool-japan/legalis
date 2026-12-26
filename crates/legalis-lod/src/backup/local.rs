//! Backups in a directory.

use super::{BackupStorage, StorageFuture, broken};
use crate::LodResult;
use std::fs::{self, File};
use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

/// Files below a directory.
#[derive(Debug, Clone)]
pub struct LocalStorage {
    root: PathBuf,
}

/// Carries out an operation on a [`LocalStorage`] without an async runtime.
///
/// # Errors
///
/// Those of the operation, and [`LodError::is_unsupported`] when it has to
/// wait, as one on another storage does.
///
/// [`LodError::is_unsupported`]: crate::LodError::is_unsupported
pub fn run_local<T>(operation: impl Future<Output = LodResult<T>>) -> LodResult<T> {
    match pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => Err(crate::LodError::unsupported(
            "waiting for a storage without an async runtime",
        )),
    }
}

impl LocalStorage {
    /// The files below `root`, which need not exist yet.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, name: &str) -> PathBuf {
        name.split('/')
            .fold(self.root.clone(), |path, part| path.join(part))
    }

    fn write(&self, name: &str, bytes: &[u8]) -> std::io::Result<bool> {
        let path = self.path(name);
        let directory = path.parent().unwrap_or(&self.root);
        fs::create_dir_all(directory)?;
        // The file gets its name when it is complete.
        let draft = directory.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
        let written = (|| {
            let mut file = File::create_new(&draft)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            match fs::hard_link(&draft, &path) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
                Err(e) => Err(e),
            }
        })();
        let cleaned = fs::remove_file(&draft);
        // The first error is the one that says what went wrong.
        let new = written?;
        cleaned?;
        if new {
            sync_directory(directory)?;
        }
        Ok(new)
    }

    fn read(&self, name: &str, limit: u64) -> LodResult<Option<Vec<u8>>> {
        let file = match File::open(self.path(name)) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(broken(format!("{name}: {e}"))),
        };
        let mut bytes = Vec::new();
        file.take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| broken(format!("{name}: {e}")))?;
        if bytes.len() as u64 > limit {
            return Err(broken(format!("{name} has more than {limit} bytes")));
        }
        Ok(Some(bytes))
    }

    fn names(&self, prefix: &str) -> std::io::Result<Vec<String>> {
        let entries = match fs::read_dir(self.path(prefix.trim_end_matches('/'))) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut names = Vec::new();
        for entry in entries {
            if let Some(name) = entry?.file_name().to_str()
                && !name.starts_with('.')
            {
                names.push(format!("{prefix}{name}"));
            }
        }
        names.sort();
        Ok(names)
    }
}

/// Makes a new name in a directory last; only Unix can open one.
fn sync_directory(directory: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        File::open(directory)?.sync_all()?;
    }
    Ok(())
}

fn ready<'a, T: Send + 'a>(result: LodResult<T>) -> StorageFuture<'a, T> {
    Box::pin(std::future::ready(result))
}

impl BackupStorage for LocalStorage {
    fn put_new<'a>(&'a self, name: &'a str, bytes: Vec<u8>) -> StorageFuture<'a, bool> {
        ready(
            self.write(name, &bytes)
                .map_err(|e| broken(format!("{name}: {e}"))),
        )
    }

    fn get<'a>(&'a self, name: &'a str, limit: u64) -> StorageFuture<'a, Option<Vec<u8>>> {
        ready(self.read(name, limit))
    }

    fn list<'a>(&'a self, prefix: &'a str) -> StorageFuture<'a, Vec<String>> {
        ready(
            self.names(prefix)
                .map_err(|e| broken(format!("{prefix}: {e}"))),
        )
    }

    fn delete<'a>(&'a self, name: &'a str) -> StorageFuture<'a, ()> {
        ready(match fs::remove_file(self.path(name)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(broken(format!("{name}: {e}"))),
            _ => Ok(()),
        })
    }
}
