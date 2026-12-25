//! Durable Raft state: the current term, the vote and the log (Raft
//! figure 2, "Persistent state on all servers ... updated on stable storage
//! before responding to RPCs").
//!
//! [`super::raft::RaftNode`] saves the state through a [`RaftStorage`]
//! before it answers a message or sends a vote request, and refuses to go
//! on when saving fails.
//!
//! * [`FileRaftStorage`]: one file, replaced atomically (written to a
//!   temporary file in the same directory, flushed with `fsync`, renamed
//!   over the old file, the directory flushed). The file is
//!   `LGRS`, version byte 1 and a newline, the SHA-256 of the JSON body in
//!   hex and a newline, then the JSON body; a file whose digest does not match is
//!   refused. Every save writes the whole log: suited to logs of up to some
//!   ten thousand entries (compact older entries into a snapshot of the
//!   state machine before that; snapshots are not implemented here).
//! * [`MemoryRaftStorage`]: kept in memory only. Clones share the state, so
//!   a node restarted in the same process finds it; a process restart
//!   loses it. For tests and single-process simulations, never for a
//!   deployment that must survive a crash.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::RaftLogEntry;
use super::raft_core::RaftError;
use crate::sync_util::lock;

/// The state Raft must keep across restarts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistentRaftState {
    /// The latest term this node has seen.
    pub current_term: u64,
    /// The candidate this node voted for in `current_term`.
    pub voted_for: Option<String>,
    /// The log.
    pub log: Vec<RaftLogEntry>,
}

/// Where a [`super::raft::RaftNode`] keeps its durable state.
pub trait RaftStorage: Send {
    /// The saved state; `None` when nothing was saved yet.
    ///
    /// # Errors
    ///
    /// [`RaftError::Storage`] when the state cannot be read or is corrupt.
    fn load(&mut self) -> Result<Option<PersistentRaftState>, RaftError>;

    /// Saves `state` durably; returns only when it is on stable storage.
    ///
    /// # Errors
    ///
    /// [`RaftError::Storage`] when it cannot be saved.
    fn save(&mut self, state: &PersistentRaftState) -> Result<(), RaftError>;
}

/// In-memory state (see the module documentation: not durable).
#[derive(Debug, Clone, Default)]
pub struct MemoryRaftStorage {
    state: Arc<Mutex<Option<PersistentRaftState>>>,
    saves: Arc<Mutex<u64>>,
}

impl MemoryRaftStorage {
    /// Empty storage.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of saves so far.
    #[must_use]
    pub fn saves(&self) -> u64 {
        *lock(&self.saves)
    }
}

impl RaftStorage for MemoryRaftStorage {
    fn load(&mut self) -> Result<Option<PersistentRaftState>, RaftError> {
        Ok(lock(&self.state).clone())
    }

    fn save(&mut self, state: &PersistentRaftState) -> Result<(), RaftError> {
        *lock(&self.state) = Some(state.clone());
        *lock(&self.saves) += 1;
        Ok(())
    }
}

/// File header: magic and format version.
pub const RAFT_STATE_MAGIC: &[u8; 5] = b"LGRS\x01";

/// Largest state file read.
pub const MAX_RAFT_STATE_BYTES: u64 = 1 << 30;

/// State in one file (see the module documentation).
#[derive(Debug, Clone)]
pub struct FileRaftStorage {
    path: PathBuf,
}

fn storage_error(what: &str, path: &Path, err: impl std::fmt::Display) -> RaftError {
    RaftError::Storage(format!("{what} {}: {err}", path.display()))
}

impl FileRaftStorage {
    /// State kept in `path` (created on the first save).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn encode(state: &PersistentRaftState) -> Result<Vec<u8>, RaftError> {
        let body = serde_json::to_vec(state).map_err(|e| RaftError::Encoding(e.to_string()))?;
        let mut bytes = RAFT_STATE_MAGIC.to_vec();
        bytes.push(b'\n');
        bytes.extend_from_slice(legalis_crypto::hash::sha256(&body).to_hex().as_bytes());
        bytes.push(b'\n');
        bytes.extend_from_slice(&body);
        Ok(bytes)
    }

    fn decode(path: &Path, bytes: &[u8]) -> Result<PersistentRaftState, RaftError> {
        let corrupt = |what: &str| storage_error("corrupt state file", path, what);
        let rest = bytes
            .strip_prefix(RAFT_STATE_MAGIC.as_slice())
            .and_then(|rest| rest.strip_prefix(b"\n"))
            .ok_or_else(|| corrupt("unknown header or version"))?;
        if rest.len() < 65 || rest[64] != b'\n' {
            return Err(corrupt("missing digest"));
        }
        let (digest, body) = (&rest[..64], &rest[65..]);
        let actual = legalis_crypto::hash::sha256(body).to_hex();
        if actual.as_bytes() != digest {
            return Err(corrupt("digest mismatch"));
        }
        serde_json::from_slice(body).map_err(|e| corrupt(&e.to_string()))
    }
}

impl RaftStorage for FileRaftStorage {
    fn load(&mut self) -> Result<Option<PersistentRaftState>, RaftError> {
        let file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(storage_error("cannot open", &self.path, err)),
        };
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(file, MAX_RAFT_STATE_BYTES + 1),
            &mut bytes,
        )
        .map_err(|e| storage_error("cannot read", &self.path, e))?;
        if bytes.len() as u64 > MAX_RAFT_STATE_BYTES {
            return Err(storage_error(
                "state file too large",
                &self.path,
                MAX_RAFT_STATE_BYTES,
            ));
        }
        Self::decode(&self.path, &bytes).map(Some)
    }

    fn save(&mut self, state: &PersistentRaftState) -> Result<(), RaftError> {
        let bytes = Self::encode(state)?;
        let directory = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let file_name = self
            .path
            .file_name()
            .ok_or_else(|| storage_error("not a file path", &self.path, "no file name"))?;
        let mut temporary_name = file_name.to_os_string();
        temporary_name.push(".tmp");
        let temporary = directory.join(temporary_name);
        {
            let mut file = std::fs::File::create(&temporary)
                .map_err(|e| storage_error("cannot create", &temporary, e))?;
            file.write_all(&bytes)
                .map_err(|e| storage_error("cannot write", &temporary, e))?;
            file.sync_all()
                .map_err(|e| storage_error("cannot flush", &temporary, e))?;
        }
        std::fs::rename(&temporary, &self.path)
            .map_err(|e| storage_error("cannot replace", &self.path, e))?;
        sync_directory(directory)?;
        Ok(())
    }
}

#[cfg(unix)]
fn sync_directory(directory: &Path) -> Result<(), RaftError> {
    std::fs::File::open(directory)
        .and_then(|d| d.sync_all())
        .map_err(|e| storage_error("cannot flush directory", directory, e))
}

#[cfg(not(unix))]
fn sync_directory(_directory: &Path) -> Result<(), RaftError> {
    // Directories cannot be opened for flushing on this platform; the
    // rename itself is atomic.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::ReplicationCommand;

    fn state() -> PersistentRaftState {
        PersistentRaftState {
            current_term: 7,
            voted_for: Some("n2".into()),
            log: vec![RaftLogEntry {
                index: 1,
                term: 3,
                command: ReplicationCommand::DeleteStatute {
                    statute_id: "s-1".into(),
                },
            }],
        }
    }

    #[test]
    fn file_state_round_trips_and_detects_corruption() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("raft.state");
        let mut storage = FileRaftStorage::new(&path);
        assert!(storage.load().expect("empty").is_none());
        storage.save(&state()).expect("save");
        let loaded = storage.load().expect("load").expect("state");
        assert_eq!(loaded.current_term, 7);
        assert_eq!(loaded.voted_for.as_deref(), Some("n2"));
        assert_eq!(loaded.log.len(), 1);
        assert!(!dir.path().join("raft.state.tmp").exists());

        let mut bytes = std::fs::read(&path).expect("read");
        let last = bytes.len() - 2;
        bytes[last] ^= 1;
        std::fs::write(&path, &bytes).expect("write");
        assert!(matches!(storage.load(), Err(RaftError::Storage(_))));
        std::fs::write(&path, b"LGRS\x02\n").expect("write");
        assert!(storage.load().is_err());
    }

    #[test]
    fn memory_storage_is_shared_by_clones() {
        let storage = MemoryRaftStorage::new();
        let mut writer = storage.clone();
        writer.save(&state()).expect("save");
        let mut reader = storage.clone();
        assert_eq!(
            reader.load().expect("load").map(|s| s.current_term),
            Some(7)
        );
        assert_eq!(storage.saves(), 1);
    }
}
