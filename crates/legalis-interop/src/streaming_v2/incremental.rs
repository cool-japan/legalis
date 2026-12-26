//! Converting a file again only when it changed.

use crate::{ConversionReport, InteropError, InteropResult, LegalConverter, LegalFormat, new_file};
use legalis_crypto::hash::sha256;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Incremental conversion updater for efficient re-conversion
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncrementalUpdate {
    /// Source file path
    pub source_path: PathBuf,
    /// Last modification time
    pub last_modified: std::time::SystemTime,
    /// The first eight bytes of the SHA-256 digest of the source, as a
    /// big-endian number. Whether a file changed is decided by the whole
    /// digest, which is in the state file.
    pub content_hash: u64,
    /// Number of statutes
    pub statute_count: usize,
}

/// The version of the state file. Version 1, of 0.1.6, had no version field:
/// it was a map from the source path to an [`IncrementalUpdate`] whose hash
/// depended on the Rust release.
const VERSION: u32 = 2;

/// A conversion that was carried out.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Conversion {
    #[serde(flatten)]
    update: IncrementalUpdate,
    /// SHA-256 of the source, in hexadecimal digits.
    sha256: String,
    source_format: LegalFormat,
    target_format: LegalFormat,
    output_path: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StateFile {
    version: u32,
    conversions: Vec<Conversion>,
}

/// Converts files, and converts them again when they changed.
///
/// A file has changed when its SHA-256 digest is another one; the time of
/// its modification does not matter. The digests are kept in a state file.
/// A state file of 0.1.6 is accepted, but it does not say enough about the
/// conversions, so that every file is converted once more.
pub struct IncrementalUpdater {
    converter: LegalConverter,
    state_file: PathBuf,
    conversions: Vec<Conversion>,
}

impl IncrementalUpdater {
    /// Creates a new incremental updater. A state file that cannot be read
    /// is replaced by the next conversion, and every file is converted
    /// again; see [`Self::open`].
    pub fn new<P: AsRef<Path>>(state_file: P) -> Self {
        let state_file = state_file.as_ref().to_path_buf();
        let conversions = load(&state_file).unwrap_or_default();
        Self {
            converter: LegalConverter::new(),
            state_file,
            conversions,
        }
    }

    /// [`Self::new`], with an error for a state file that is there and
    /// cannot be read.
    ///
    /// # Errors
    ///
    /// [`InteropError::IoError`], [`InteropError::SerializationError`] for a
    /// file that is not a state file, and
    /// [`InteropError::UnsupportedFeature`] for one of a later version.
    pub fn open<P: AsRef<Path>>(state_file: P) -> InteropResult<Self> {
        let state_file = state_file.as_ref().to_path_buf();
        let conversions = load(&state_file)?;
        Ok(Self {
            converter: LegalConverter::new(),
            state_file,
            conversions,
        })
    }

    /// Checks if a file needs re-conversion: it was not converted yet, its
    /// content changed since, or an output is no longer there.
    ///
    /// # Errors
    ///
    /// [`InteropError::IoError`] when the file cannot be read.
    pub fn needs_update<P: AsRef<Path>>(&self, path: P) -> InteropResult<bool> {
        let path = path.as_ref();
        let digest = sha256(&std::fs::read(path)?).to_hex();
        let mut known = self
            .conversions
            .iter()
            .filter(|c| c.update.source_path == path)
            .peekable();
        Ok(known.peek().is_none() || known.any(|c| c.sha256 != digest || !c.output_path.exists()))
    }

    /// Converts a file only if this conversion - from this content, between
    /// these formats, to this output - was not carried out yet, or the
    /// output is no longer there. The report is about the import and the
    /// export.
    ///
    /// # Errors
    ///
    /// Those of the conversion, and [`InteropError::ValidationError`] when
    /// the output is the input. The output and the state file are written in
    /// full or not at all.
    pub fn convert_if_modified<P: AsRef<Path>>(
        &mut self,
        input_path: P,
        source_format: LegalFormat,
        target_format: LegalFormat,
        output_path: P,
    ) -> InteropResult<Option<ConversionReport>> {
        let (input_path, output_path) = (input_path.as_ref(), output_path.as_ref());
        new_file::check_distinct(input_path, output_path)?;
        let last_modified = std::fs::metadata(input_path)?.modified()?;
        let source = std::fs::read_to_string(input_path)?;
        let digest = sha256(source.as_bytes());
        let hex = digest.to_hex();
        let done = |c: &Conversion| {
            c.update.source_path == input_path
                && c.sha256 == hex
                && c.source_format == source_format
                && c.target_format == target_format
                && c.output_path == output_path
        };
        if output_path.exists() && self.conversions.iter().any(done) {
            return Ok(None);
        }

        let (output, report) = self
            .converter
            .convert(&source, source_format, target_format)?;
        new_file::write(output_path, output.as_bytes())?;

        let mut start = [0; 8];
        for (to, from) in start.iter_mut().zip(digest.as_bytes()) {
            *to = *from;
        }
        // What was in the output before is no longer there.
        self.conversions.retain(|c| c.output_path != output_path);
        self.conversions.push(Conversion {
            update: IncrementalUpdate {
                source_path: input_path.to_path_buf(),
                last_modified,
                content_hash: u64::from_be_bytes(start),
                statute_count: report.statutes_converted,
            },
            sha256: hex,
            source_format,
            target_format,
            output_path: output_path.to_path_buf(),
        });
        self.save_state()?;
        Ok(Some(report))
    }

    /// What is known about the conversions of the file at `path`.
    pub fn updates<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = &'a IncrementalUpdate> {
        let of_path = move |c: &&Conversion| c.update.source_path == path;
        self.conversions.iter().filter(of_path).map(|c| &c.update)
    }

    fn save_state(&self) -> InteropResult<()> {
        let state = StateFile {
            version: VERSION,
            conversions: self.conversions.clone(),
        };
        let content = serde_json::to_string_pretty(&state)
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;
        new_file::write(&self.state_file, content.as_bytes())
    }
}

fn load(path: &Path) -> InteropResult<Vec<Conversion>> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let unreadable = |e: serde_json::Error| {
        InteropError::SerializationError(format!("'{}' is no state file: {e}", path.display()))
    };
    let state: serde_json::Value = serde_json::from_str(&content).map_err(unreadable)?;
    match state.get("version").and_then(serde_json::Value::as_u64) {
        Some(version) if version == u64::from(VERSION) => {
            let state: StateFile = serde_json::from_value(state).map_err(unreadable)?;
            Ok(state.conversions)
        }
        Some(version) => Err(InteropError::UnsupportedFeature(format!(
            "state file version {version}; this version reads 1 and {VERSION}"
        ))),
        None => {
            // Version 1. Neither its hash nor its formats can be checked.
            serde_json::from_value::<HashMap<PathBuf, IncrementalUpdate>>(state)
                .map_err(unreadable)?;
            Ok(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn test_incremental_updater_new() {
        let temp_dir = TempDir::new().unwrap();
        let updater = IncrementalUpdater::new(temp_dir.path().join("state.json"));
        assert_eq!(updater.conversions.len(), 0);
    }

    #[test]
    fn test_incremental_updater_needs_update() {
        let temp_dir = TempDir::new().unwrap();
        let test_file = temp_dir.path().join("test.txt");
        std::fs::write(&test_file, "test content").unwrap();

        let updater = IncrementalUpdater::new(temp_dir.path().join("state.json"));
        assert!(updater.needs_update(&test_file).unwrap());
    }

    #[test]
    fn test_incremental_update_serialization() {
        let update = IncrementalUpdate {
            source_path: PathBuf::from("/test/path.txt"),
            last_modified: std::time::SystemTime::UNIX_EPOCH,
            content_hash: 12345,
            statute_count: 10,
        };

        let json = serde_json::to_string(&update).unwrap();
        let deserialized: IncrementalUpdate = serde_json::from_str(&json).unwrap();

        assert_eq!(update.source_path, deserialized.source_path);
        assert_eq!(update.content_hash, deserialized.content_hash);
        assert_eq!(update.statute_count, deserialized.statute_count);
    }

    /// The layout of 0.1.6, which wrote its `HashMap<PathBuf,
    /// IncrementalUpdate>` with `serde_json::to_string_pretty`. The struct is
    /// unchanged; the text was written by hand.
    const STATE_V016: &str = r#"{
  "input.l4": {
    "source_path": "input.l4",
    "last_modified": {
      "secs_since_epoch": 1766600000,
      "nanos_since_epoch": 123456789
    },
    "content_hash": 11874303493013529201,
    "statute_count": 1
  }
}"#;

    #[test]
    fn state_files_of_every_version() -> TestResult {
        let directory = TempDir::new()?;
        let path = directory.path().join("state.json");
        let open = |text: &str| {
            std::fs::write(&path, text)?;
            IncrementalUpdater::open(&path)
        };
        assert!(open(STATE_V016)?.conversions.is_empty());
        assert!(open("{").is_err());
        assert!(open(r#"{"a": 1}"#).is_err());
        assert!(open(r#"{"version": 2, "conversions": 1}"#).is_err());
        assert!(matches!(
            open(r#"{"version": 3}"#),
            Err(InteropError::UnsupportedFeature(_))
        ));
        std::fs::remove_file(&path)?;
        assert!(IncrementalUpdater::open(&path)?.conversions.is_empty());
        Ok(())
    }

    #[test]
    fn the_state_says_what_was_converted() -> TestResult {
        let directory = TempDir::new()?;
        let path = |name: &str| directory.path().join(name);
        std::fs::write(path("in"), "abc RULE a WHEN x THEN P MAY y")?;
        let mut updater = IncrementalUpdater::open(path("state"))?;
        let mut convert = |to: &str| {
            updater.convert_if_modified(path("in"), LegalFormat::L4, LegalFormat::Catala, path(to))
        };
        // The source is not L4: no output, no state, no temporary file.
        assert!(convert("out").is_err());
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 1);
        std::fs::write(path("in"), "RULE a WHEN x THEN P MAY y")?;
        assert!(convert("in").is_err());
        assert!(convert("out")?.is_some());
        assert!(convert("other")?.is_some());
        assert!(convert("out")?.is_none());
        let updater = IncrementalUpdater::open(path("state"))?;
        assert!(!updater.needs_update(path("in"))?);
        let input = path("in");
        let update = updater.updates(&input).next().ok_or("no update")?;
        assert_eq!(update.statute_count, 1);
        // printf 'RULE a WHEN x THEN P MAY y' | shasum -a 256
        assert_eq!(format!("{:016x}", update.content_hash), "7d2e6ceadbc56968");
        std::fs::remove_file(path("other"))?;
        assert!(updater.needs_update(path("in"))?);
        Ok(())
    }
}
