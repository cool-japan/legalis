//! Opening script files: regular files only.
//!
//! Opening a FIFO blocks until a writer appears, and reading a device such
//! as `/dev/zero` never ends. Script files are read before any engine limit
//! is armed, so a path that is not a regular file would hang the run beyond
//! the reach of the `timeout` permission. The file type is therefore checked
//! twice, as in the `legalis-lua` adapter: on the path before opening it,
//! and on the opened handle (which also catches a path swapped for anything
//! other than a FIFO between the two steps). A FIFO swapped in during that
//! window can still block the open itself; closing that gap would need a
//! non-blocking open through platform-specific flags.

use super::engine::ScriptError;
use std::fs::{File, FileType};
use std::path::Path;

/// Open `path` for reading if, and only if, it is a regular file (after
/// following symbolic links).
pub(crate) fn open_regular(path: &Path) -> Result<File, ScriptError> {
    let io_error = |source: std::io::Error| ScriptError::Io {
        path: path.display().to_string(),
        source,
    };
    let before = std::fs::metadata(path).map_err(io_error)?;
    require_regular(before.file_type(), path)?;
    let file = File::open(path).map_err(io_error)?;
    let opened = file.metadata().map_err(io_error)?;
    require_regular(opened.file_type(), path)?;
    Ok(file)
}

/// Whether `path` is a regular file, refusing anything else with
/// [`ScriptError::NotRegularFile`] (and a missing path with
/// [`ScriptError::Io`]).
pub(crate) fn require_regular_path(path: &Path) -> Result<(), ScriptError> {
    let metadata = std::fs::metadata(path).map_err(|source| ScriptError::Io {
        path: path.display().to_string(),
        source,
    })?;
    require_regular(metadata.file_type(), path)
}

fn require_regular(file_type: FileType, path: &Path) -> Result<(), ScriptError> {
    if file_type.is_file() {
        return Ok(());
    }
    Err(ScriptError::NotRegularFile {
        path: path.display().to_string(),
        file_type: describe(file_type),
    })
}

fn describe(file_type: FileType) -> &'static str {
    if file_type.is_dir() {
        return "a directory";
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if file_type.is_fifo() {
            return "a FIFO";
        }
        if file_type.is_char_device() {
            return "a character device";
        }
        if file_type.is_block_device() {
            return "a block device";
        }
        if file_type.is_socket() {
            return "a socket";
        }
    }
    "not a regular file"
}
