//! Files that appear under their name only when they are complete.

use crate::{InteropError, InteropResult};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A file that is written beside its final place and moved there by
/// [`Self::finish`]. Without that call the final place is left as it was.
/// What is not a regular file (a pipe, a terminal) is written directly.
#[derive(Debug)]
pub(crate) struct NewFile {
    writer: Option<BufWriter<File>>,
    temporary: Option<PathBuf>,
    path: PathBuf,
}

impl NewFile {
    pub(crate) fn create(path: &Path) -> io::Result<Self> {
        static CREATED: AtomicU64 = AtomicU64::new(0);
        // A link is followed, not replaced.
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if fs::metadata(&path).is_ok_and(|m| !m.is_file()) {
            let file = OpenOptions::new().write(true).open(&path)?;
            return Ok(Self {
                writer: Some(BufWriter::new(file)),
                temporary: None,
                path,
            });
        }
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
        loop {
            let n = CREATED.fetch_add(1, Ordering::Relaxed);
            let mut temporary = std::ffi::OsString::from(".");
            temporary.push(name);
            temporary.push(format!(".{}-{n}.tmp", std::process::id()));
            let temporary = path.with_file_name(temporary);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
            {
                Ok(file) => {
                    return Ok(Self {
                        writer: Some(BufWriter::new(file)),
                        temporary: Some(temporary),
                        path,
                    });
                }
                // Left behind by a process that had the same number.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Completes the file.
    pub(crate) fn finish(mut self) -> io::Result<()> {
        if let Some(mut writer) = self.writer.take() {
            writer.flush()?;
        }
        if let Some(temporary) = &self.temporary {
            fs::rename(temporary, &self.path)?;
        }
        self.temporary = None;
        Ok(())
    }
}

impl Write for NewFile {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match &mut self.writer {
            Some(writer) => writer.write(buffer),
            None => Err(io::Error::other("the file is finished")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.as_mut().map_or(Ok(()), Write::flush)
    }
}

impl Drop for NewFile {
    fn drop(&mut self) {
        self.writer = None;
        if let Some(temporary) = &self.temporary {
            // Nothing can be done about a file that cannot be removed.
            let _ = fs::remove_file(temporary);
        }
    }
}

/// Writes `content` to `path`, in full or not at all.
pub(crate) fn write(path: &Path, content: &[u8]) -> InteropResult<()> {
    let mut file = NewFile::create(path)?;
    file.write_all(content)?;
    file.finish()?;
    Ok(())
}

/// An error when `output` is the file `input`.
pub(crate) fn check_distinct(input: &Path, output: &Path) -> InteropResult<()> {
    let same = match (fs::canonicalize(input), fs::canonicalize(output)) {
        (Ok(input), Ok(output)) => input == output,
        _ => false,
    };
    if same {
        return Err(InteropError::ValidationError(format!(
            "the output '{}' is the input",
            output.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_appears_when_it_is_complete() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("out");
        fs::write(&path, "before")?;
        let mut file = NewFile::create(&path)?;
        file.write_all(b"half")?;
        file.flush()?;
        assert_eq!(fs::read_to_string(&path)?, "before");
        drop(file);
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        let mut file = NewFile::create(&path)?;
        file.write_all(b"all")?;
        file.finish()?;
        assert_eq!(fs::read_to_string(&path)?, "all");
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        assert!(check_distinct(&path, &directory.path().join(".").join("out")).is_err());
        assert!(check_distinct(&path, &directory.path().join("other")).is_ok());
        Ok(())
    }
}
