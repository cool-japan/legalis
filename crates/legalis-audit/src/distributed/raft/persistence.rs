//! The state Raft must keep across restarts: the current term, the vote of
//! that term and the log (Figure 2, "persistent state on all servers").
//!
//! [`super::RaftNode`] writes through a [`RaftPersistence`] before it sends
//! any message that depends on the change (a granted vote, a stored entry).
//! A store must therefore make each call durable before it returns.

use super::LogEntry;
use crate::distributed::{DistributedError, NodeId};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// Term and vote of a node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardState {
    /// The latest term the node has seen.
    pub current_term: u64,
    /// The candidate the node voted for in `current_term`.
    pub voted_for: Option<NodeId>,
}

/// Durable storage of a Raft node's [`HardState`] and log.
pub trait RaftPersistence: Send {
    /// The stored state and log (empty for a new node).
    ///
    /// # Errors
    ///
    /// When the stored state cannot be read; the node must not start.
    fn load(&mut self) -> Result<(HardState, Vec<LogEntry>), DistributedError>;

    /// Stores `state`, durably, before returning.
    ///
    /// # Errors
    ///
    /// When it could not be stored.
    fn save_hard_state(&mut self, state: &HardState) -> Result<(), DistributedError>;

    /// Removes every entry at log index `first_index` (1-based) and after,
    /// then appends `entries` (which take the indices from `first_index`),
    /// durably, before returning.
    ///
    /// # Errors
    ///
    /// When it could not be stored.
    fn replace_from(
        &mut self,
        first_index: u64,
        entries: &[LogEntry],
    ) -> Result<(), DistributedError>;
}

/// Keeps the state in memory. **Not durable**: a node that restarts with a
/// fresh `MemoryPersistence` has forgotten its vote and its log, and may
/// vote twice in one term, which breaks Raft's safety. For tests and for
/// nodes whose restart is treated as a new member.
#[derive(Debug, Clone, Default)]
pub struct MemoryPersistence {
    state: HardState,
    log: Vec<LogEntry>,
}

impl MemoryPersistence {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

fn truncate_index(first_index: u64) -> Result<usize, DistributedError> {
    first_index
        .checked_sub(1)
        .and_then(|i| usize::try_from(i).ok())
        .ok_or_else(|| DistributedError::StorageError("log indices start at 1".into()))
}

impl RaftPersistence for MemoryPersistence {
    fn load(&mut self) -> Result<(HardState, Vec<LogEntry>), DistributedError> {
        Ok((self.state.clone(), self.log.clone()))
    }

    fn save_hard_state(&mut self, state: &HardState) -> Result<(), DistributedError> {
        self.state = state.clone();
        Ok(())
    }

    fn replace_from(
        &mut self,
        first_index: u64,
        entries: &[LogEntry],
    ) -> Result<(), DistributedError> {
        let keep = truncate_index(first_index)?;
        if keep > self.log.len() {
            return Err(DistributedError::StorageError(format!(
                "cannot append at index {first_index} after {} entries",
                self.log.len()
            )));
        }
        self.log.truncate(keep);
        self.log.extend_from_slice(entries);
        Ok(())
    }
}

/// [`RaftPersistence::load`] must be called before the log is written
/// (a write before it is refused, so that an existing log is never
/// appended to blindly).
///
/// Stores the state in a directory: `raft_state.json` (replaced atomically:
/// written to a temporary file, synced, renamed, directory synced) and
/// `raft_log.jsonl` (one entry per line, appended and synced; a truncation
/// rewrites the file atomically).
///
/// A crash during an append can leave a torn last line; it is dropped on
/// [`RaftPersistence::load`] (the node had not acknowledged that entry,
/// because acknowledgements are sent only after a store returns). Any other
/// unreadable line is an error.
#[derive(Debug)]
pub struct FilePersistence {
    dir: PathBuf,
    /// Entries in the log file; `None` until [`RaftPersistence::load`] has
    /// read it.
    log_len: Option<usize>,
}

/// Longest log line read back (an entry is one audit record).
const MAX_LINE: usize = 4 * 1024 * 1024;

fn io_error(what: &str, path: &Path, err: impl std::fmt::Display) -> DistributedError {
    DistributedError::StorageError(format!("{what} {}: {err}", path.display()))
}

impl FilePersistence {
    /// A store in `dir` (created if missing).
    ///
    /// # Errors
    ///
    /// [`DistributedError::StorageError`] when the directory cannot be
    /// created.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, DistributedError> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(|e| io_error("cannot create", &dir, e))?;
        Ok(Self { dir, log_len: None })
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join("raft_state.json")
    }

    fn log_path(&self) -> PathBuf {
        self.dir.join("raft_log.jsonl")
    }

    fn sync_dir(&self) -> Result<(), DistributedError> {
        // Directories can be opened and synced on Unix; elsewhere the
        // rename itself is the durability point the platform offers.
        #[cfg(unix)]
        {
            File::open(&self.dir)
                .and_then(|d| d.sync_all())
                .map_err(|e| io_error("cannot sync", &self.dir, e))?;
        }
        Ok(())
    }

    fn replace_file(&self, path: &Path, bytes: &[u8]) -> Result<(), DistributedError> {
        let tmp = path.with_extension("tmp");
        let mut file = File::create(&tmp).map_err(|e| io_error("cannot create", &tmp, e))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| io_error("cannot write", &tmp, e))?;
        std::fs::rename(&tmp, path).map_err(|e| io_error("cannot rename to", path, e))?;
        self.sync_dir()
    }

    fn encode_lines(entries: &[LogEntry]) -> Result<Vec<u8>, DistributedError> {
        let mut out = Vec::new();
        for entry in entries {
            serde_json::to_writer(&mut out, entry).map_err(|e| {
                DistributedError::StorageError(format!("cannot encode a log entry: {e}"))
            })?;
            out.push(b'\n');
        }
        Ok(out)
    }

    fn read_log(&self) -> Result<Vec<LogEntry>, DistributedError> {
        let path = self.log_path();
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_error("cannot open", &path, e)),
        };
        let mut reader = BufReader::new(file);
        let mut entries = Vec::new();
        let mut line = Vec::new();
        let mut line_no = 0usize;
        loop {
            line.clear();
            let read = (&mut reader)
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut line)
                .map_err(|e| io_error("cannot read", &path, e))?;
            if read == 0 {
                break;
            }
            line_no += 1;
            let complete = line.last() == Some(&b'\n');
            if line.len() > MAX_LINE {
                return Err(io_error(
                    "over-long line in",
                    &path,
                    format!("line {line_no}"),
                ));
            }
            if !complete {
                // A torn final append: never acknowledged, dropped.
                tracing::warn!(path = %path.display(), line = line_no, "dropping a torn last Raft log line");
                break;
            }
            let entry = serde_json::from_slice::<LogEntry>(&line).map_err(|e| {
                io_error("unreadable entry in", &path, format!("line {line_no}: {e}"))
            })?;
            entries.push(entry);
        }
        Ok(entries)
    }
}

impl RaftPersistence for FilePersistence {
    fn load(&mut self) -> Result<(HardState, Vec<LogEntry>), DistributedError> {
        let path = self.state_path();
        let state = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| io_error("unreadable state in", &path, e))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HardState::default(),
            Err(e) => return Err(io_error("cannot read", &path, e)),
        };
        let log = self.read_log()?;
        // Rewrite the log so that a dropped torn line is gone before the
        // next append.
        self.replace_file(&self.log_path(), &Self::encode_lines(&log)?)?;
        self.log_len = Some(log.len());
        Ok((state, log))
    }

    fn save_hard_state(&mut self, state: &HardState) -> Result<(), DistributedError> {
        let bytes = serde_json::to_vec(state)
            .map_err(|e| DistributedError::StorageError(format!("cannot encode the state: {e}")))?;
        self.replace_file(&self.state_path(), &bytes)
    }

    fn replace_from(
        &mut self,
        first_index: u64,
        entries: &[LogEntry],
    ) -> Result<(), DistributedError> {
        let log_len = self.log_len.ok_or_else(|| {
            DistributedError::StorageError(
                "the Raft log must be loaded before it is written".into(),
            )
        })?;
        let keep = truncate_index(first_index)?;
        if keep > log_len {
            return Err(DistributedError::StorageError(format!(
                "cannot append at index {first_index} after {log_len} entries"
            )));
        }
        let path = self.log_path();
        if keep == log_len {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|e| io_error("cannot open", &path, e))?;
            file.write_all(&Self::encode_lines(entries)?)
                .and_then(|()| file.sync_all())
                .map_err(|e| io_error("cannot append to", &path, e))?;
        } else {
            let mut log = self.read_log()?;
            log.truncate(keep);
            log.extend_from_slice(entries);
            self.replace_file(&path, &Self::encode_lines(&log)?)?;
        }
        self.log_len = Some(keep + entries.len());
        Ok(())
    }
}
