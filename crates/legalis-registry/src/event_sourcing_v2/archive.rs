//! Cold-storage archive files of [`super::EventArchiver`].
//!
//! One file per batch, named `<batch uuid>.lgea`, in
//! [`super::ColdStorageConfig::archive_path`]:
//!
//! | bytes | content |
//! |---|---|
//! | 4 | magic `LGEA` |
//! | 1 | format version ([`ARCHIVE_FORMAT_VERSION`]) |
//! | 1 | flags: bit 0 = payload is gzip (RFC 1952); other bits must be 0 |
//! | 32 | SHA-256 transcript under `crypto_contexts::EVENT_ARCHIVE_DIGEST` over the batch id, the flags byte and the payload |
//! | rest | payload: the JSON of the [`super::ArchivedEventBatch`] |
//!
//! Files are written to a temporary name in the same directory, flushed to
//! disk and renamed into place, so a crash leaves either no file or a
//! complete one; the events leave the event store only after the rename.
//! Reading checks the size bound ([`MAX_ARCHIVE_FILE_BYTES`]), the header,
//! the digest, the decompressed size bound and that the batch id inside
//! matches the file name.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::{ArchivedEventBatch, Uuid};
use crate::crypto_contexts;
use crate::error::{ServiceError, ServiceResult};

/// The archive file format version written.
pub const ARCHIVE_FORMAT_VERSION: u8 = 1;
/// The extension of archive files.
pub const ARCHIVE_FILE_EXTENSION: &str = "lgea";
/// The largest archive file read.
pub const MAX_ARCHIVE_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// The largest decompressed payload accepted.
const MAX_PAYLOAD_BYTES: u64 = 256 * 1024 * 1024;
const MAGIC: &[u8; 4] = b"LGEA";
const FLAG_GZIP: u8 = 1;
const HEADER_LEN: usize = 4 + 1 + 1 + 32;

fn digest(id: Uuid, flags: u8, payload: &[u8]) -> ServiceResult<[u8; 32]> {
    let mut t = legalis_crypto::hash::Transcript::new(crypto_contexts::EVENT_ARCHIVE_DIGEST)?;
    t.append("batch-id", id.as_bytes())
        .append("flags", &[flags])
        .append("payload", payload);
    Ok(t.finalize_sha256()?.into_bytes())
}

/// The bytes of the archive file of `batch`.
pub(super) fn encode(batch: &ArchivedEventBatch) -> ServiceResult<Vec<u8>> {
    let json = serde_json::to_vec(batch)
        .map_err(|e| ServiceError::Internal(format!("encoding an event batch: {e}")))?;
    let (flags, payload) = if batch.compressed {
        let gz = oxiarc_deflate::gzip::gzip_compress(&json, 6)
            .map_err(|e| ServiceError::Internal(format!("compressing an event batch: {e}")))?;
        (FLAG_GZIP, gz)
    } else {
        (0, json)
    };
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(MAGIC);
    out.push(ARCHIVE_FORMAT_VERSION);
    out.push(flags);
    out.extend_from_slice(&digest(batch.id, flags, &payload)?);
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Parses and verifies the archive file bytes of the batch `expected_id`.
pub(super) fn decode(bytes: &[u8], expected_id: Uuid) -> ServiceResult<ArchivedEventBatch> {
    let integrity =
        |why: &str| ServiceError::Integrity(format!("event archive {expected_id}: {why}"));
    if bytes.len() < HEADER_LEN {
        return Err(integrity("shorter than the header"));
    }
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_ARCHIVE_FILE_BYTES {
        return Err(integrity("larger than the archive size bound"));
    }
    if &bytes[..4] != MAGIC {
        return Err(integrity("not an event archive (magic)"));
    }
    if bytes[4] != ARCHIVE_FORMAT_VERSION {
        return Err(integrity(&format!("unknown format version {}", bytes[4])));
    }
    let flags = bytes[5];
    if flags & !FLAG_GZIP != 0 {
        return Err(integrity("unknown flags"));
    }
    let payload = &bytes[HEADER_LEN..];
    if digest(expected_id, flags, payload)?[..] != bytes[6..HEADER_LEN] {
        return Err(integrity("digest mismatch (altered or misnamed file)"));
    }
    let json = if flags & FLAG_GZIP != 0 {
        let mut reader = oxiarc_deflate::InflateReader::gzip(payload)
            .with_max_output(MAX_PAYLOAD_BYTES)
            .take(MAX_PAYLOAD_BYTES.saturating_add(1));
        let mut out = Vec::new();
        reader
            .read_to_end(&mut out)
            .map_err(|e| integrity(&format!("does not decompress: {e}")))?;
        if u64::try_from(out.len()).unwrap_or(u64::MAX) > MAX_PAYLOAD_BYTES {
            return Err(integrity("decompressed payload exceeds its bound"));
        }
        out
    } else {
        payload.to_vec()
    };
    let batch: ArchivedEventBatch = serde_json::from_slice(&json)
        .map_err(|e| integrity(&format!("payload is not an event batch: {e}")))?;
    if batch.id != expected_id {
        return Err(integrity("batch id differs from the file name"));
    }
    if batch.compressed != (flags & FLAG_GZIP != 0) {
        return Err(integrity("compression flag differs from the header"));
    }
    Ok(batch)
}

/// The path of the archive file of `id` under `dir`.
pub(super) fn file_path(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(format!("{}.{ARCHIVE_FILE_EXTENSION}", id.hyphenated()))
}

/// The batch id of an archive file name (`<lower-case hyphenated uuid>.lgea`).
pub(super) fn id_of(file_name: &str) -> Option<Uuid> {
    let stem = file_name.strip_suffix(&format!(".{ARCHIVE_FILE_EXTENSION}"))?;
    let id = Uuid::parse_str(stem).ok()?;
    (id.hyphenated().to_string() == stem).then_some(id)
}

/// Writes `batch` atomically (temporary file, fsync, rename, directory
/// fsync where the platform allows it).
pub(super) fn write(dir: &Path, batch: &ArchivedEventBatch) -> ServiceResult<PathBuf> {
    let bytes = encode(batch)?;
    let persistence = |what: &str, e: std::io::Error| {
        ServiceError::Persistence(format!("event archive {}: {what}: {e}", dir.display()))
    };
    std::fs::create_dir_all(dir).map_err(|e| persistence("creating the directory", e))?;
    let target = file_path(dir, batch.id);
    if target.exists() {
        return Err(ServiceError::Refused(format!(
            "event archive {} exists already",
            target.display()
        )));
    }
    let temp = dir.join(format!(
        ".{}.{ARCHIVE_FILE_EXTENSION}.tmp",
        batch.id.hyphenated()
    ));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| persistence("creating the temporary file", e))?;
        file.write_all(&bytes)
            .map_err(|e| persistence("writing", e))?;
        file.sync_all().map_err(|e| persistence("flushing", e))?;
        std::fs::rename(&temp, &target).map_err(|e| persistence("renaming", e))
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    #[cfg(unix)]
    if let Ok(handle) = std::fs::File::open(dir) {
        // Persist the rename itself; failure leaves a complete file that
        // may not survive a power loss, which the caller cannot improve.
        let _ = handle.sync_all();
    }
    Ok(target)
}

/// Reads and verifies the archive file of `id`.
pub(super) fn read(dir: &Path, id: Uuid) -> ServiceResult<ArchivedEventBatch> {
    let path = file_path(dir, id);
    let file = std::fs::File::open(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ServiceError::invalid(format!("no archived batch {id}"))
        } else {
            ServiceError::Persistence(format!("reading {}: {e}", path.display()))
        }
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_ARCHIVE_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| ServiceError::Persistence(format!("reading {}: {e}", path.display())))?;
    decode(&bytes, id)
}

/// The ids of the archive files under `dir` (none when it does not exist),
/// sorted.
pub(super) fn list(dir: &Path) -> ServiceResult<Vec<Uuid>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(ServiceError::Persistence(format!(
                "listing {}: {e}",
                dir.display()
            )));
        }
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry
            .map_err(|e| ServiceError::Persistence(format!("listing {}: {e}", dir.display())))?;
        if let Some(id) = entry.file_name().to_str().and_then(id_of) {
            ids.push(id);
        }
    }
    ids.sort();
    Ok(ids)
}
