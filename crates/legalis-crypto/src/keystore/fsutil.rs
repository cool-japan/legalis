//! File-system helpers of the software key store: the writer lock, atomic
//! replacement and private file modes.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{CryptoError, Result};

/// Name of the lock file inside a key-store directory.
pub(crate) const LOCK_FILE: &str = ".lock";

/// An exclusive advisory lock on a key-store directory, released on drop.
pub(crate) struct DirLock {
    _file: File,
}

/// Options for a file readable and writable by the owner only.
fn private_options() -> OpenOptions {
    let mut o = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

/// Takes the directory's writer lock, waiting at most `timeout`.
///
/// Errors: [`CryptoError::Io`] with kind `TimedOut` when another writer
/// holds the lock past the deadline; other I/O errors as they occur.
pub(crate) fn lock_dir(dir: &Path, timeout: Duration) -> Result<DirLock> {
    let file = private_options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))
        .map_err(|e| CryptoError::io("open key store lock file", &e))?;
    let deadline = Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(DirLock { _file: file }),
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(CryptoError::Io {
                        context: "key store lock held by another writer",
                        kind: ErrorKind::TimedOut,
                    });
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::Error(e)) => {
                return Err(CryptoError::io("lock key store", &e));
            }
        }
    }
}

/// Creates `dir` (mode 0700 on unix) if it does not exist, and makes sure
/// an existing one is private.
///
/// On unix an existing directory with any group or other permission bit is
/// tightened to 0700: key ids, the lock file and temporary file names must
/// not be listable by other users, even though every key file is 0600. If
/// the process cannot change the mode (for example the directory belongs to
/// another user) the open fails with [`CryptoError::Io`] rather than
/// proceeding in a shared directory. A path that exists but is not a
/// directory is an [`CryptoError::Io`] error as well.
pub(crate) fn ensure_dir(dir: &Path) -> Result<()> {
    match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => return restrict_dir(dir, &meta),
        Ok(_) => {
            return Err(CryptoError::Io {
                context: "key store path is not a directory",
                kind: ErrorKind::NotADirectory,
            });
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(CryptoError::io("inspect key store directory", &e)),
    }
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
        .map_err(|e| CryptoError::io("create key store directory", &e))?;
    // The umask can only remove bits, but check anyway: the guarantee is
    // about the resulting mode, not the requested one.
    let meta =
        std::fs::metadata(dir).map_err(|e| CryptoError::io("inspect key store directory", &e))?;
    restrict_dir(dir, &meta)
}

#[cfg(unix)]
fn restrict_dir(dir: &Path, meta: &std::fs::Metadata) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o077 == 0 {
        return Ok(());
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| CryptoError::io("restrict key store directory to mode 0700", &e))
}

#[cfg(not(unix))]
fn restrict_dir(_dir: &Path, _meta: &std::fs::Metadata) -> Result<()> {
    // Outside unix access is governed by ACLs inherited from the parent
    // directory; there is no mode to tighten.
    Ok(())
}

/// Writes `bytes` to `dir/name` atomically: a private temporary file in the
/// same directory is written and synced, renamed over the target, and the
/// directory is synced. Readers see the old or the new file, never a
/// partial one. The caller must hold the directory lock.
pub(crate) fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let suffix = crate::encoding::hex_encode(&crate::rand::random_array::<8>()?);
    let tmp: PathBuf = dir.join(format!(".{name}.{suffix}.tmp"));
    let result = (|| {
        let mut f = private_options()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| CryptoError::io("create temporary key file", &e))?;
        f.write_all(bytes)
            .map_err(|e| CryptoError::io("write temporary key file", &e))?;
        f.sync_all()
            .map_err(|e| CryptoError::io("sync temporary key file", &e))?;
        drop(f);
        std::fs::rename(&tmp, dir.join(name))
            .map_err(|e| CryptoError::io("replace key file", &e))?;
        sync_dir(dir)
    })();
    if result.is_err() {
        // Best effort: a stale temporary file is ignored by readers anyway.
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| CryptoError::io("sync key store directory", &e))
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> Result<()> {
    // Directory handles cannot be synced portably outside unix; the rename
    // itself is atomic on NTFS.
    Ok(())
}
