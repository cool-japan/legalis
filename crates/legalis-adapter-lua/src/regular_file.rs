//! Reading script and request files: regular files only, with a size cap.
//!
//! Opening a FIFO blocks until a writer appears, and reading a device such
//! as `/dev/zero` never ends, so a path that is not a regular file would
//! hang `legalis-lua validate` (which has no watchdog) or the request read
//! of `legalis-lua run` (which happens before the watchdog is armed). The
//! file type is therefore checked twice: on the path before opening it, and
//! on the opened handle, which also catches a path that was swapped between
//! the two steps for anything other than a FIFO. A FIFO swapped in during
//! that window can still block the open itself; closing that gap would need
//! a non-blocking open through platform-specific flags.

use crate::protocol::{ErrorInfo, ErrorKind};
use std::fs::{File, FileType};
use std::io::Read;
use std::path::Path;

/// Read the regular file at `path`, refusing other file types and files
/// larger than `limit` bytes. `what` names the file in error messages
/// (for example "script" or "request").
///
/// # Errors
///
/// [`ErrorKind::InvalidRequest`] when `path` is not a regular file or holds
/// more than `limit` bytes; [`ErrorKind::Io`] when it cannot be inspected,
/// opened or read.
pub fn read_regular_file(path: &Path, limit: u64, what: &str) -> Result<Vec<u8>, ErrorInfo> {
    let shown = path.display();
    let io_error = |action: &str, e: std::io::Error| {
        ErrorInfo::new(
            ErrorKind::Io,
            format!("cannot {action} {what} {shown}: {e}"),
        )
    };
    let before = std::fs::metadata(path).map_err(|e| io_error("open", e))?;
    require_regular(before.file_type(), path, what)?;
    let file = File::open(path).map_err(|e| io_error("open", e))?;
    let opened = file.metadata().map_err(|e| io_error("inspect", e))?;
    require_regular(opened.file_type(), path, what)?;

    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| io_error("read", e))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
        return Err(ErrorInfo::new(
            ErrorKind::InvalidRequest,
            format!("{what} {shown} is larger than {limit} bytes"),
        ));
    }
    Ok(bytes)
}

fn require_regular(file_type: FileType, path: &Path, what: &str) -> Result<(), ErrorInfo> {
    if file_type.is_file() {
        return Ok(());
    }
    Err(ErrorInfo::new(
        ErrorKind::InvalidRequest,
        format!(
            "{what} {} is not a regular file ({})",
            path.display(),
            describe(file_type)
        ),
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("legalis-lua-regular-")
            .tempdir_in(std::env::temp_dir())
            .unwrap_or_else(|e| panic!("tempdir: {e}"))
    }

    #[test]
    fn reads_up_to_the_limit_and_refuses_one_byte_more() {
        let dir = temp_dir();
        let path = dir.path().join("f");
        std::fs::write(&path, b"12345").unwrap_or_else(|e| panic!("{e}"));
        let bytes = read_regular_file(&path, 5, "script").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(bytes, b"12345");
        let err = match read_regular_file(&path, 4, "script") {
            Ok(_) => panic!("5 bytes must exceed a limit of 4"),
            Err(e) => e,
        };
        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(
            err.message.contains("larger than 4 bytes"),
            "{}",
            err.message
        );
    }

    #[test]
    fn missing_file_is_io() {
        let dir = temp_dir();
        let err = match read_regular_file(&dir.path().join("absent"), 10, "request") {
            Ok(_) => panic!("a missing file must fail"),
            Err(e) => e,
        };
        assert_eq!(err.kind, ErrorKind::Io);
        assert!(err.message.contains("request"), "{}", err.message);
    }

    #[test]
    fn directory_is_refused() {
        let dir = temp_dir();
        let err = match read_regular_file(dir.path(), 10, "script") {
            Ok(_) => panic!("a directory must be refused"),
            Err(e) => e,
        };
        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert!(err.message.contains("a directory"), "{}", err.message);
    }

    #[cfg(unix)]
    #[test]
    fn character_device_is_refused() {
        let err = match read_regular_file(Path::new("/dev/zero"), 10, "script") {
            Ok(_) => panic!("/dev/zero must be refused"),
            Err(e) => e,
        };
        assert!(err.message.contains("character device"), "{}", err.message);
    }
}
