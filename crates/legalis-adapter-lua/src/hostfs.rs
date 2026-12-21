//! The `fs` host table: file access confined to granted directories.
//!
//! * Granted directories are canonicalised once, up front (relative grants
//!   are resolved against the request `cwd`).
//! * Every target path is canonicalised (resolving `..` and symlinks)
//!   before the containment check, so a symlink inside a granted directory
//!   that points outside it is denied.
//! * Writes canonicalise the *parent* directory, refuse a final component
//!   that is a symlink or not a plain name, and replace the target by
//!   renaming a temporary file over it (a rename replaces a directory entry
//!   and never follows a symlink).
//! * Because a write replaces the file atomically, the result is a new
//!   inode: hard links to the old file keep the old content, and the new
//!   file is owned by the user running the runner. The permission bits of
//!   a replaced regular file are kept; a new file gets `0666` reduced by
//!   the umask, like `File::create`. The temporary file is named
//!   `.legalis-lua-write-*`; if the process is killed in the middle of a
//!   write (for example by the timeout watchdog) it can be left behind in
//!   the granted directory.
//! * Reads are capped at the run's memory limit before any byte is copied.
//!
//! Remaining race: another process that swaps a checked directory for a
//! symlink between the check and the open can redirect one operation. The
//! runner is meant for a user's own scripts, not for hostile local users.

use crate::limits::LimitState;
use crate::protocol::{ErrorInfo, ErrorKind, FilesystemPermissions};
use mlua::{Lua, Table};
use std::fmt;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Name prefix of the temporary file a write goes through.
const TEMP_PREFIX: &str = ".legalis-lua-write-";

/// Error raised into Lua when a path is outside the grant.
#[derive(Debug, Clone)]
pub(crate) struct HostDenied(pub(crate) String);

impl fmt::Display for HostDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "permission denied: {}", self.0)
    }
}

impl std::error::Error for HostDenied {}

/// Canonical filesystem grant.
#[derive(Debug, Clone)]
pub(crate) struct FsGrant {
    cwd: PathBuf,
    read_roots: Vec<PathBuf>,
    write_roots: Vec<PathBuf>,
}

impl FsGrant {
    /// Canonicalise a grant. `Ok(None)` when nothing is granted.
    pub(crate) fn resolve(
        cwd: &str,
        permissions: &FilesystemPermissions,
    ) -> Result<Option<Self>, ErrorInfo> {
        if permissions.is_empty() {
            return Ok(None);
        }
        let cwd = canonical_dir(Path::new(cwd), "cwd")?;
        let mut write_roots = Vec::new();
        for dir in &permissions.write {
            write_roots.push(canonical_dir(&cwd.join(dir), "write grant")?);
        }
        let mut read_roots = write_roots.clone();
        for dir in &permissions.read {
            read_roots.push(canonical_dir(&cwd.join(dir), "read grant")?);
        }
        Ok(Some(Self {
            cwd,
            read_roots,
            write_roots,
        }))
    }

    fn absolute(&self, path: &str) -> PathBuf {
        self.cwd.join(path)
    }

    fn readable(&self, canonical: &Path) -> bool {
        self.read_roots
            .iter()
            .any(|root| canonical.starts_with(root))
    }

    fn writable(&self, canonical: &Path) -> bool {
        self.write_roots
            .iter()
            .any(|root| canonical.starts_with(root))
    }

    /// Canonical path of an existing readable target, or `Ok(None)` when it
    /// does not exist but its parent is readable.
    fn readable_target(&self, path: &str) -> mlua::Result<Option<PathBuf>> {
        let absolute = self.absolute(path);
        match absolute.canonicalize() {
            Ok(canonical) if self.readable(&canonical) => Ok(Some(canonical)),
            Ok(_) => Err(denied(path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let parent = absolute
                    .parent()
                    .and_then(|p| p.canonicalize().ok())
                    .ok_or_else(|| denied(path))?;
                if self.readable(&parent) {
                    Ok(None)
                } else {
                    Err(denied(path))
                }
            }
            Err(_) => Err(denied(path)),
        }
    }

    /// Canonical write target (parent canonical, final component checked).
    fn writable_target(&self, path: &str) -> mlua::Result<PathBuf> {
        let absolute = self.absolute(path);
        let name = match absolute.components().next_back() {
            Some(Component::Normal(name)) => name.to_os_string(),
            _ => return Err(denied(path)),
        };
        let parent = absolute
            .parent()
            .and_then(|p| p.canonicalize().ok())
            .ok_or_else(|| denied(path))?;
        if !self.writable(&parent) {
            return Err(denied(path));
        }
        let target = parent.join(name);
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.file_type().is_symlink() => Err(denied(path)),
            Ok(meta) if meta.is_dir() => Err(mlua::Error::runtime(format!(
                "fs.write: {path} is a directory"
            ))),
            _ => Ok(target),
        }
    }
}

fn canonical_dir(path: &Path, what: &str) -> Result<PathBuf, ErrorInfo> {
    let canonical = path.canonicalize().map_err(|e| {
        ErrorInfo::new(
            ErrorKind::InvalidRequest,
            format!("{what} {} cannot be resolved: {e}", path.display()),
        )
    })?;
    if !canonical.is_dir() {
        return Err(ErrorInfo::new(
            ErrorKind::InvalidRequest,
            format!("{what} {} is not a directory", path.display()),
        ));
    }
    Ok(canonical)
}

fn denied(path: &str) -> mlua::Error {
    mlua::Error::external(HostDenied(format!(
        "{path} is outside the directories granted to this script"
    )))
}

fn io_error(op: &str, path: &str, error: &std::io::Error) -> mlua::Error {
    mlua::Error::runtime(format!("{op}: {path}: {error}"))
}

/// Build the `fs` table.
pub(crate) fn fs_table(lua: &Lua, grant: FsGrant, limits: &Arc<LimitState>) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    let grant = Arc::new(grant);

    let g = Arc::clone(&grant);
    let state = Arc::clone(limits);
    table.raw_set(
        "read",
        lua.create_function(move |lua, path: String| {
            let target = g
                .readable_target(&path)?
                .ok_or_else(|| mlua::Error::runtime(format!("fs.read: {path}: not found")))?;
            let cap = state.memory_bytes();
            let file = std::fs::File::open(&target).map_err(|e| io_error("fs.read", &path, &e))?;
            let mut bytes = Vec::new();
            file.take(cap.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|e| io_error("fs.read", &path, &e))?;
            if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
                return Err(state.raise(crate::protocol::ErrorKind::MemoryLimit));
            }
            lua.create_string(&bytes)
        })?,
    )?;

    let g = Arc::clone(&grant);
    table.raw_set(
        "exists",
        lua.create_function(move |_lua, path: String| Ok(g.readable_target(&path)?.is_some()))?,
    )?;

    let g = Arc::clone(&grant);
    table.raw_set(
        "list",
        lua.create_function(move |_lua, path: String| {
            let target = g
                .readable_target(&path)?
                .ok_or_else(|| mlua::Error::runtime(format!("fs.list: {path}: not found")))?;
            let mut names = Vec::new();
            for entry in std::fs::read_dir(&target).map_err(|e| io_error("fs.list", &path, &e))? {
                let entry = entry.map_err(|e| io_error("fs.list", &path, &e))?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            names.sort();
            Ok(names)
        })?,
    )?;

    let g = Arc::clone(&grant);
    table.raw_set(
        "write",
        lua.create_function(move |_lua, (path, data): (String, mlua::LuaString)| {
            let target = g.writable_target(&path)?;
            let parent = target.parent().ok_or_else(|| denied(&path))?.to_path_buf();
            // Mode of the file being replaced (a regular file; the final
            // component was already checked not to be a symlink).
            let existing = std::fs::symlink_metadata(&target)
                .ok()
                .filter(std::fs::Metadata::is_file)
                .map(|meta| meta.permissions());
            let mut builder = tempfile::Builder::new();
            builder.prefix(TEMP_PREFIX);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // Same default as `File::create`: 0666 reduced by the umask
                // (tempfile's own default would be 0600).
                builder.permissions(std::fs::Permissions::from_mode(0o666));
            }
            let mut temp = builder
                .tempfile_in(&parent)
                .map_err(|e| io_error("fs.write", &path, &e))?;
            temp.write_all(&data.as_bytes())
                .map_err(|e| io_error("fs.write", &path, &e))?;
            temp.flush().map_err(|e| io_error("fs.write", &path, &e))?;
            if let Some(permissions) = existing {
                temp.as_file()
                    .set_permissions(permissions)
                    .map_err(|e| io_error("fs.write", &path, &e))?;
            }
            temp.persist(&target)
                .map_err(|e| io_error("fs.write", &path, &e.error))?;
            Ok(())
        })?,
    )?;

    Ok(table)
}
