//! Directory-confined file access for Rhai scripts (the `fs` module).
//!
//! Registered only when the manifest grants `filesystem = true`; the grant
//! is the script's working directory. Every target is canonicalised
//! (resolving `..` and symlinks) and must lie inside the grant, so symlinks
//! pointing outside are denied. Writes canonicalise the parent directory and
//! refuse a final component that is a symlink. A process that swaps a
//! checked directory for a symlink between check and use could still
//! redirect one operation: the runner is meant for a user's own scripts.

use rhai::{Array, Dynamic, EvalAltResult, Module, Position};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Prefix of every denial message (used to classify the failure).
pub const DENIED_PREFIX: &str = "permission denied";

/// A canonical directory grant.
#[derive(Debug, Clone)]
pub struct FsGrant {
    root: PathBuf,
    base: PathBuf,
    max_read_bytes: u64,
    denied: Arc<AtomicBool>,
}

type FsResult<T> = Result<T, Box<EvalAltResult>>;

fn runtime_error(message: String) -> Box<EvalAltResult> {
    Box::new(EvalAltResult::ErrorRuntime(
        Dynamic::from(message),
        Position::NONE,
    ))
}

impl FsGrant {
    /// Grant `root` (canonicalised); relative script paths resolve against
    /// `root` as well. `denied` is set whenever access is refused.
    pub fn new(root: &Path, max_read_bytes: u64, denied: Arc<AtomicBool>) -> std::io::Result<Self> {
        let root = root.canonicalize()?;
        Ok(Self {
            base: root.clone(),
            root,
            max_read_bytes,
            denied,
        })
    }

    fn deny(&self, what: &str, path: &str) -> Box<EvalAltResult> {
        self.denied.store(true, Ordering::SeqCst);
        runtime_error(format!(
            "{DENIED_PREFIX}: {what} {path} is outside the granted directory {}",
            self.root.display()
        ))
    }

    fn inside(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
    }

    /// Resolve an existing path for reading.
    fn resolve_existing(&self, what: &str, path: &str) -> FsResult<PathBuf> {
        let joined = self.base.join(path);
        let canonical = joined
            .canonicalize()
            .map_err(|e| runtime_error(format!("fs: cannot access {path}: {e}")))?;
        if self.inside(&canonical) {
            Ok(canonical)
        } else {
            Err(self.deny(what, path))
        }
    }

    /// Resolve a write target: canonical parent inside the grant, a normal
    /// final component that is not a symlink.
    fn resolve_write(&self, path: &str) -> FsResult<PathBuf> {
        let joined = self.base.join(path);
        let name = match joined.components().next_back() {
            Some(Component::Normal(name)) => name.to_os_string(),
            _ => return Err(runtime_error(format!("fs.write: invalid file name {path}"))),
        };
        let parent = joined
            .parent()
            .ok_or_else(|| runtime_error(format!("fs.write: invalid path {path}")))?
            .canonicalize()
            .map_err(|e| runtime_error(format!("fs.write: cannot access parent of {path}: {e}")))?;
        if !self.inside(&parent) {
            return Err(self.deny("write", path));
        }
        let target = parent.join(name);
        if let Ok(meta) = std::fs::symlink_metadata(&target) {
            if meta.file_type().is_symlink() {
                return Err(self.deny("write through symlink", path));
            }
            if meta.is_dir() {
                return Err(runtime_error(format!("fs.write: {path} is a directory")));
            }
            // A FIFO, socket or device node: opening it for writing can block
            // forever (a FIFO with no reader), beyond the timeout's reach.
            if !meta.is_file() {
                return Err(runtime_error(format!(
                    "fs.write: {path} is not a regular file"
                )));
            }
        }
        Ok(target)
    }

    fn too_large(&self, path: &str, size: u64) -> Box<EvalAltResult> {
        Box::new(EvalAltResult::ErrorDataTooLarge(
            format!(
                "fs.read of {path} ({size} bytes or more, limit {})",
                self.max_read_bytes
            ),
            Position::NONE,
        ))
    }

    /// Read a regular file. FIFOs, sockets and device nodes are refused
    /// before opening (opening or reading them could block forever, out of
    /// reach of the wall-clock timeout), and the read itself is bounded so
    /// a file that grows after the size check cannot exceed the limit.
    fn read(&self, path: &str) -> FsResult<String> {
        let target = self.resolve_existing("read", path)?;
        let meta = std::fs::metadata(&target)
            .map_err(|e| runtime_error(format!("fs.read: {path}: {e}")))?;
        if !meta.is_file() {
            return Err(runtime_error(format!(
                "fs.read: {path} is not a regular file"
            )));
        }
        if meta.len() > self.max_read_bytes {
            return Err(self.too_large(path, meta.len()));
        }
        let file = std::fs::File::open(&target)
            .map_err(|e| runtime_error(format!("fs.read: {path}: {e}")))?;
        let opened = file
            .metadata()
            .map_err(|e| runtime_error(format!("fs.read: {path}: {e}")))?;
        if !opened.is_file() {
            return Err(runtime_error(format!(
                "fs.read: {path} is not a regular file"
            )));
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(file, self.max_read_bytes.saturating_add(1)),
            &mut bytes,
        )
        .map_err(|e| runtime_error(format!("fs.read: {path}: {e}")))?;
        let read = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if read > self.max_read_bytes {
            return Err(self.too_large(path, read));
        }
        String::from_utf8(bytes).map_err(|e| runtime_error(format!("fs.read: {path}: {e}")))
    }

    fn write(&self, path: &str, data: &str) -> FsResult<()> {
        let target = self.resolve_write(path)?;
        std::fs::write(&target, data).map_err(|e| runtime_error(format!("fs.write: {path}: {e}")))
    }

    fn list(&self, path: &str) -> FsResult<Array> {
        let target = self.resolve_existing("list", path)?;
        let mut names: Vec<String> = std::fs::read_dir(&target)
            .map_err(|e| runtime_error(format!("fs.list: {path}: {e}")))?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        Ok(names.into_iter().map(Dynamic::from).collect())
    }

    fn exists(&self, path: &str) -> FsResult<bool> {
        let joined = self.base.join(path);
        // Refuse lexically escaping paths before touching the filesystem, so
        // the answer cannot reveal anything about the outside.
        if joined
            .components()
            .any(|c| matches!(c, Component::ParentDir))
            || !joined.starts_with(&self.root)
        {
            return match joined.canonicalize() {
                Ok(canonical) if self.inside(&canonical) => Ok(true),
                _ => Err(self.deny("exists", path)),
            };
        }
        match joined.canonicalize() {
            Ok(canonical) if self.inside(&canonical) => Ok(true),
            Ok(_) => Err(self.deny("exists", path)),
            Err(_) => {
                // A missing file: answer only when its parent is inside.
                match joined.parent().map(Path::canonicalize) {
                    Some(Ok(parent)) if self.inside(&parent) => Ok(false),
                    Some(Ok(_)) => Err(self.deny("exists", path)),
                    _ => Ok(false),
                }
            }
        }
    }

    /// The `fs` module: `fs::read(path)`, `fs::write(path, text)`,
    /// `fs::list(dir)` (sorted names) and `fs::exists(path)`.
    pub fn module(self) -> Module {
        let grant = Arc::new(self);
        let mut module = Module::new();
        let g = Arc::clone(&grant);
        module.set_native_fn("read", move |path: &str| g.read(path));
        let g = Arc::clone(&grant);
        module.set_native_fn("write", move |path: &str, data: &str| g.write(path, data));
        let g = Arc::clone(&grant);
        module.set_native_fn("list", move |path: &str| g.list(path));
        let g = Arc::clone(&grant);
        module.set_native_fn("exists", move |path: &str| g.exists(path));
        module
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(dir: &Path) -> FsGrant {
        FsGrant::new(dir, 1024, Arc::new(AtomicBool::new(false))).expect("grant")
    }

    #[test]
    fn read_write_list_inside_the_grant() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let g = grant(root.path());
        g.write("a.txt", "hello").expect("write");
        assert_eq!(g.read("a.txt").expect("read"), "hello");
        assert!(g.exists("a.txt").expect("exists"));
        assert!(!g.exists("missing.txt").expect("exists"));
        let names: Vec<String> = g
            .list(".")
            .expect("list")
            .into_iter()
            .map(|d| d.to_string())
            .collect();
        assert_eq!(names, vec!["a.txt".to_string()]);
    }

    #[test]
    fn escapes_are_denied() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let inner = root.path().join("inner");
        std::fs::create_dir_all(&inner).expect("mkdir");
        std::fs::write(root.path().join("secret.txt"), "s").expect("write");
        let denied = Arc::new(AtomicBool::new(false));
        let g = FsGrant::new(&inner, 1024, Arc::clone(&denied)).expect("grant");

        assert!(g.read("../secret.txt").is_err());
        assert!(denied.load(Ordering::SeqCst));
        assert!(g.write("../escape.txt", "x").is_err());
        assert!(!root.path().join("escape.txt").exists());
        assert!(g.exists("../secret.txt").is_err());
        // A missing outside path is refused too (no existence oracle).
        assert!(g.exists("../no-such-dir/x.txt").is_err());
        assert!(g.exists("../no-such.txt").is_err());
        assert!(g.list("..").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_out_of_the_grant_are_denied() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let inner = root.path().join("inner");
        std::fs::create_dir_all(&inner).expect("mkdir");
        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, "o").expect("write");
        std::os::unix::fs::symlink(&outside, inner.join("link.txt")).expect("symlink");
        let g = grant(&inner);
        assert!(g.read("link.txt").is_err());
        assert!(g.write("link.txt", "x").is_err());
        assert_eq!(std::fs::read_to_string(&outside).expect("read"), "o");
    }

    #[test]
    fn large_reads_are_refused() {
        let root = tempfile::TempDir::new().expect("tempdir");
        std::fs::write(root.path().join("big.txt"), vec![b'x'; 4096]).expect("write");
        let g = grant(root.path());
        assert!(g.read("big.txt").is_err());
    }
}
