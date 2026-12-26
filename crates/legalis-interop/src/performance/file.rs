//! Reading large files in parts.

use crate::{InteropError, InteropResult};
use std::fs::File;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Reads a text file as a whole, in ranges or line by line, with ordinary
/// file operations. Only the part that is asked for is in memory.
#[derive(Debug, Clone)]
pub struct BufferedFileReader {
    path: PathBuf,
    size: u64,
}

impl BufferedFileReader {
    /// Looks up the file. It is opened again for every operation.
    ///
    /// # Errors
    ///
    /// [`InteropError::IoError`] when there is no such file, or `path` is a
    /// directory.
    pub fn open(path: impl AsRef<Path>) -> InteropResult<Self> {
        let path = path.as_ref().to_path_buf();
        let metadata = std::fs::metadata(&path)?;
        if metadata.is_dir() {
            let message = format!("{} is a directory", path.display());
            return Err(Error::new(ErrorKind::InvalidInput, message).into());
        }
        Ok(Self {
            path,
            size: metadata.len(),
        })
    }

    /// The size of the file in bytes when it was opened.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Reads the file contents as a string.
    ///
    /// # Errors
    ///
    /// [`InteropError::IoError`]; also for a file that is not UTF-8.
    pub fn read_to_string(&self) -> InteropResult<String> {
        Ok(std::fs::read_to_string(&self.path)?)
    }

    /// Reads `length` bytes from byte `start`.
    ///
    /// # Errors
    ///
    /// [`InteropError::IoError`] of the kind `UnexpectedEof` for a range
    /// that is not inside the file, without reserving memory for it;
    /// [`InteropError::ParseError`] when the range is not UTF-8 text, in
    /// particular when it starts or ends inside a character.
    pub fn read_range(&self, start: u64, length: u64) -> InteropResult<String> {
        let mut file = File::open(&self.path)?;
        let size = file.metadata()?.len();
        let outside = || {
            let message = format!("bytes {start}+{length} are not inside a file of {size} bytes");
            InteropError::IoError(Error::new(ErrorKind::UnexpectedEof, message))
        };
        if start.checked_add(length).is_none_or(|end| end > size) {
            return Err(outside());
        }
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(length).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != length {
            return Err(outside());
        }
        String::from_utf8(bytes).map_err(|e| {
            let at = start + e.utf8_error().valid_up_to() as u64;
            InteropError::ParseError(format!("Invalid UTF-8 at byte {at}: {e}"))
        })
    }

    /// Reads the file line by line lazily.
    ///
    /// # Errors
    ///
    /// [`InteropError::IoError`] when the file cannot be opened; each line
    /// has its own result.
    pub fn lines(&self) -> InteropResult<impl Iterator<Item = InteropResult<String>> + use<>> {
        let reader = BufReader::new(File::open(&self.path)?);
        Ok(reader
            .lines()
            .map(|line| line.map_err(InteropError::IoError)))
    }
}

/// [`BufferedFileReader`] under the name of 0.1.6. It never mapped a file
/// into memory: a mapped file that another process shortens or changes is
/// undefined behaviour in Rust, so mapping one takes unsafe code, which this
/// crate does not have.
#[deprecated(
    since = "0.1.7",
    note = "use BufferedFileReader; nothing is memory-mapped"
)]
pub struct MmapFileReader {
    inner: BufferedFileReader,
}

#[allow(deprecated)]
impl MmapFileReader {
    /// As [`BufferedFileReader::open`].
    ///
    /// # Errors
    ///
    /// As [`BufferedFileReader::open`].
    pub fn open(path: impl AsRef<Path>) -> InteropResult<Self> {
        let inner = BufferedFileReader::open(path)?;
        Ok(Self { inner })
    }

    /// Returns the file size in bytes.
    pub fn size(&self) -> u64 {
        self.inner.size()
    }

    /// Reads the file contents as a string.
    ///
    /// # Errors
    ///
    /// As [`BufferedFileReader::read_to_string`].
    pub fn read_to_string(&self) -> InteropResult<String> {
        self.inner.read_to_string()
    }

    /// Reads a specific range from the file.
    ///
    /// # Errors
    ///
    /// As [`BufferedFileReader::read_range`].
    pub fn read_range(&self, start: u64, length: u64) -> InteropResult<String> {
        self.inner.read_range(start, length)
    }

    /// Reads the file line by line lazily.
    ///
    /// # Errors
    ///
    /// As [`BufferedFileReader::lines`].
    pub fn lines(&self) -> InteropResult<impl Iterator<Item = InteropResult<String>>> {
        self.inner.lines()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_read_and_checked() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert!(BufferedFileReader::open(dir.path()).is_err());
        assert!(BufferedFileReader::open(dir.path().join("none")).is_err());
        let path = dir.path().join("file.txt");
        // 'é' is two bytes, at 6 and 7.
        let text = format!("012345é\n{}", "line\n".repeat(50_000));
        std::fs::write(&path, &text)?;
        let reader = BufferedFileReader::open(&path)?;
        assert_eq!(reader.size(), 250_009);
        assert_eq!(reader.read_range(2, 6)?, "2345é");
        assert_eq!(reader.read_range(250_005, 4)?, "ine\n");
        assert_eq!(reader.read_range(250_009, 0)?, "");
        for (start, length) in [(6, 1), (7, 3)] {
            let answer = reader.read_range(start, length);
            assert!(
                matches!(answer, Err(InteropError::ParseError(_))),
                "{answer:?}"
            );
        }
        for (start, length) in [(250_009, 1), (0, u64::MAX), (u64::MAX, u64::MAX)] {
            let answer = reader.read_range(start, length);
            assert!(
                matches!(answer, Err(InteropError::IoError(_))),
                "{answer:?}"
            );
        }
        assert_eq!(reader.lines()?.count(), 50_001);
        assert_eq!(reader.read_to_string()?, text);
        Ok(())
    }
}
