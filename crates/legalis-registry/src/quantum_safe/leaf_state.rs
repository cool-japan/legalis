//! Durable records of the one-time leaves a [`MerkleSigner`](super::MerkleSigner)
//! has consumed.
//!
//! A Lamport leaf that signs two different messages gives away enough of its
//! secret for forgeries, so a stateful hash-based signer must never use a
//! leaf twice, across clones and across restarts (NIST SP 800-208 §8.1,
//! RFC 8391 §5.1: the state is updated *before* the signature is released).
//! [`MerkleSigner::create`](super::MerkleSigner::create) starts a record in a
//! [`LeafStateStore`], [`MerkleSigner::open`](super::MerkleSigner::open)
//! reads it back after a restart, and each reservation of a leaf is written
//! durably before the signature is computed.
//!
//! # Record format (version 1)
//!
//! ```text
//! "LGLS" || 0x01 || height (u8) || root (32 bytes)
//!        || bitmap length (u32 BE) || bitmap || tag (32 bytes)
//! ```
//!
//! Bit `i % 8` of bitmap byte `i / 8` is set when leaf `i` is consumed; the
//! bitmap has `ceil(2^height / 8)` bytes. `tag` is
//! `HMAC-SHA256(k, F(ONE_TIME_LEAF_STATE) || F(everything before the tag))`
//! with `F(x) = u64be(len(x)) || x` and `k` derived from the signer's master
//! seed, so a record cannot be forged or moved to another key without the
//! seed. A record is refused when its root or height differ from the
//! signer's.
//!
//! What the tag cannot do: an attacker who can replace the file with an
//! *older genuine* record (a roll-back, e.g. from a backup) makes leaves
//! look unused again. Keep the record on storage that is not restored from
//! backups, and never run two signers of one key from two copies of it.
//! A *missing* record is an error of `open`, never read as "nothing used".

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use legalis_crypto::mac::{hmac_sha256, verify_hmac_sha256};

use super::{SHA256_BYTES, tagged_hash};
use crate::crypto_contexts::ONE_TIME_LEAF_STATE;
use crate::error::{ServiceError, ServiceResult};

const MAGIC: &[u8; 4] = b"LGLS";
const VERSION: u8 = 1;
const CTX_STATE_KEY: &[u8] = b"merkle-leaf-state-key";
/// Fixed bytes of a record besides the bitmap.
const OVERHEAD: usize = 4 + 1 + 1 + SHA256_BYTES + 4 + SHA256_BYTES;
/// The largest record (height 16: 8192 bitmap bytes).
pub(crate) const MAX_RECORD_LEN: usize = OVERHEAD + (1 << super::hash_sig::MAX_MERKLE_HEIGHT) / 8;

/// Where the consumed-leaf record of a signer lives.
///
/// `store` must return only once the bytes are on stable storage: the
/// signer releases a signature after `store` returned `Ok`.
pub trait LeafStateStore: Send + fmt::Debug {
    /// The stored record, or `None` when nothing was stored yet.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Persistence`] when the record cannot be read.
    fn load(&mut self) -> ServiceResult<Option<Vec<u8>>>;

    /// Replaces the record with `record`, durably.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Persistence`] when it cannot be written.
    fn store(&mut self, record: &[u8]) -> ServiceResult<()>;
}

/// A record in a file, replaced atomically: written to a temporary file in
/// the same directory, flushed to disk (`fsync`), renamed over the record,
/// and the directory flushed (on Unix).
///
/// From its first use until it is dropped, the store holds an exclusive
/// (advisory) lock on `<path>.lock`, so a second signer, in this or another
/// process, cannot work from the same record at the same time.
#[derive(Debug)]
pub struct FileLeafStateStore {
    path: PathBuf,
    lock: Option<fs::File>,
}

impl FileLeafStateStore {
    /// The record at `path` (created on the first reservation).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: None,
        }
    }

    /// The record's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn sibling(&self, suffix: &str) -> ServiceResult<PathBuf> {
        let mut name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .ok_or_else(|| {
                ServiceError::invalid(format!(
                    "leaf-state path {} names no file",
                    self.path.display()
                ))
            })?;
        name.push(suffix);
        Ok(self.path.with_file_name(name))
    }

    fn acquire(&mut self) -> ServiceResult<()> {
        if self.lock.is_some() {
            return Ok(());
        }
        let path = self.sibling(".lock")?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|err| persistence("creating", &path, err))?;
        match file.try_lock() {
            Ok(()) => {
                self.lock = Some(file);
                Ok(())
            }
            Err(fs::TryLockError::WouldBlock) => Err(ServiceError::Persistence(format!(
                "another signer is using the leaf-state record {}",
                self.path.display()
            ))),
            Err(fs::TryLockError::Error(err)) => Err(persistence("locking", &path, err)),
        }
    }
}

fn persistence(what: &str, path: &Path, err: std::io::Error) -> ServiceError {
    ServiceError::Persistence(format!("{what} {}: {err}", path.display()))
}

impl LeafStateStore for FileLeafStateStore {
    fn load(&mut self) -> ServiceResult<Option<Vec<u8>>> {
        self.acquire()?;
        let metadata = match fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(persistence("reading", &self.path, err)),
        };
        if metadata.len() > MAX_RECORD_LEN as u64 {
            return Err(ServiceError::Integrity(format!(
                "leaf-state record {} is {} bytes, more than a record can be",
                self.path.display(),
                metadata.len()
            )));
        }
        fs::read(&self.path)
            .map(Some)
            .map_err(|err| persistence("reading", &self.path, err))
    }

    fn store(&mut self, record: &[u8]) -> ServiceResult<()> {
        self.acquire()?;
        let tmp = self.sibling(".tmp")?;
        {
            let mut file =
                fs::File::create(&tmp).map_err(|err| persistence("creating", &tmp, err))?;
            file.write_all(record)
                .map_err(|err| persistence("writing", &tmp, err))?;
            file.sync_all()
                .map_err(|err| persistence("flushing", &tmp, err))?;
        }
        fs::rename(&tmp, &self.path).map_err(|err| persistence("replacing", &self.path, err))?;
        sync_parent(&self.path)
    }
}

#[cfg(unix)]
fn sync_parent(path: &Path) -> ServiceResult<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::File::open(&parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|err| persistence("flushing directory", &parent, err))
}

#[cfg(not(unix))]
fn sync_parent(_path: &Path) -> ServiceResult<()> {
    // Directories cannot be opened for flushing here; the rename itself is
    // atomic.
    Ok(())
}

/// A record held in memory, shared by its clones: a stand-in for a store
/// that survives the signer (tests, or a caller that persists the bytes
/// itself through [`MemoryLeafStateStore::record`]).
#[derive(Debug, Clone, Default)]
pub struct MemoryLeafStateStore {
    record: Arc<Mutex<Option<Vec<u8>>>>,
    fail_writes: Arc<Mutex<bool>>,
}

impl MemoryLeafStateStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// The stored record.
    pub fn record(&self) -> Option<Vec<u8>> {
        crate::sync_util::lock(&self.record).clone()
    }

    /// Replaces the stored record (to simulate tampering or a restore).
    pub fn set_record(&self, record: Option<Vec<u8>>) {
        *crate::sync_util::lock(&self.record) = record;
    }

    /// Makes later writes fail (to simulate a full disk).
    pub fn fail_writes(&self, fail: bool) {
        *crate::sync_util::lock(&self.fail_writes) = fail;
    }
}

impl LeafStateStore for MemoryLeafStateStore {
    fn load(&mut self) -> ServiceResult<Option<Vec<u8>>> {
        Ok(self.record())
    }

    fn store(&mut self, record: &[u8]) -> ServiceResult<()> {
        if *crate::sync_util::lock(&self.fail_writes) {
            return Err(ServiceError::Persistence(
                "the in-memory leaf-state store refuses writes".into(),
            ));
        }
        self.set_record(Some(record.to_vec()));
        Ok(())
    }
}

fn frame(out: &mut Vec<u8>, part: &[u8]) {
    out.extend_from_slice(&(part.len() as u64).to_be_bytes());
    out.extend_from_slice(part);
}

fn state_key(master_seed: &[u8; 32]) -> [u8; 32] {
    tagged_hash(CTX_STATE_KEY, &[master_seed])
}

fn mac_message(body: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(body.len() + ONE_TIME_LEAF_STATE.len() + 16);
    frame(&mut message, ONE_TIME_LEAF_STATE.as_bytes());
    frame(&mut message, body);
    message
}

fn bitmap_len(height: u8) -> usize {
    (1usize << height).div_ceil(8)
}

/// Encodes the record of `used` leaves.
pub(crate) fn encode(
    master_seed: &[u8; 32],
    height: u8,
    root: &[u8; 32],
    used: &std::collections::BTreeSet<u32>,
) -> ServiceResult<Vec<u8>> {
    let len = bitmap_len(height);
    let mut bitmap = vec![0u8; len];
    for &leaf in used {
        let index = leaf as usize;
        if let Some(byte) = bitmap.get_mut(index / 8) {
            *byte |= 1 << (index % 8);
        }
    }
    let mut body = Vec::with_capacity(OVERHEAD + len);
    body.extend_from_slice(MAGIC);
    body.push(VERSION);
    body.push(height);
    body.extend_from_slice(root);
    body.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
    body.extend_from_slice(&bitmap);
    let tag = hmac_sha256(&state_key(master_seed), &mac_message(&body))?;
    body.extend_from_slice(tag.as_bytes());
    Ok(body)
}

/// Decodes a record for the signer `(master_seed, height, root)` and returns
/// the consumed leaves. Never panics; every malformed, foreign or forged
/// record is an error.
pub(crate) fn decode(
    master_seed: &[u8; 32],
    height: u8,
    root: &[u8; 32],
    record: &[u8],
) -> ServiceResult<std::collections::BTreeSet<u32>> {
    let refuse = |why: &str| Err(ServiceError::Integrity(format!("leaf-state record: {why}")));
    if record.len() > MAX_RECORD_LEN {
        return refuse("too long");
    }
    if record.len() < OVERHEAD {
        return refuse("too short");
    }
    let (body, tag) = record.split_at(record.len() - SHA256_BYTES);
    if verify_hmac_sha256(&state_key(master_seed), &mac_message(body), tag).is_err() {
        return refuse("the tag does not match this key (forged, damaged or another key's)");
    }
    if body.get(..4) != Some(MAGIC.as_slice()) {
        return refuse("not a leaf-state record");
    }
    if body.get(4) != Some(&VERSION) {
        return refuse("unknown format version");
    }
    if body.get(5) != Some(&height) {
        return refuse("recorded for another tree height");
    }
    if body.get(6..6 + SHA256_BYTES) != Some(root.as_slice()) {
        return refuse("recorded for another public key");
    }
    let len_bytes: [u8; 4] = match body
        .get(6 + SHA256_BYTES..10 + SHA256_BYTES)
        .and_then(|b| b.try_into().ok())
    {
        Some(bytes) => bytes,
        None => return refuse("truncated"),
    };
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len != bitmap_len(height) {
        return refuse("bitmap length does not fit the tree");
    }
    let bitmap = match body.get(10 + SHA256_BYTES..) {
        Some(bitmap) if bitmap.len() == len => bitmap,
        _ => return refuse("bitmap length does not match the record"),
    };
    let leaves = 1u32 << height;
    let mut used = std::collections::BTreeSet::new();
    for (byte_index, byte) in bitmap.iter().enumerate() {
        for bit in 0..8u32 {
            if byte & (1 << bit) != 0 {
                let leaf = (byte_index as u32) * 8 + bit;
                if leaf >= leaves {
                    return refuse("marks a leaf outside the tree");
                }
                used.insert(leaf);
            }
        }
    }
    Ok(used)
}
