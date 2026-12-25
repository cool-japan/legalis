//! Repair and migration of JSONL audit logs in place.
//!
//! Both run under the same exclusive file lock as appends, never change the
//! file in place: they write the new content to a temporary file next to it,
//! `fsync` it, rename it over the log and `fsync` the directory, and they
//! keep the original under a backup name first. An appender in another
//! process that opened the old file notices the replacement after it gets
//! the lock and re-opens the path (see the parent module).

use super::{Line, classify, still_at_path};
use crate::chain::{ChainMigrationReport, migrate_chain};
use crate::{AuditError, AuditRecord, AuditResult};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// A line of the original file that held several complete records.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SplitLine {
    /// 1-based line number in the original file.
    pub line: usize,
    /// How many records it held (each is now on its own line).
    pub records: usize,
}

/// What [`repair_jsonl`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct JsonlRepairReport {
    /// The repaired file.
    pub path: PathBuf,
    /// Lines in the original file (a final line without a newline counts).
    pub lines_read: usize,
    /// Records in the repaired file.
    pub records_kept: usize,
    /// Blank lines dropped.
    pub blank_lines_dropped: usize,
    /// Lines that held several complete records and were split.
    pub split_lines: Vec<SplitLine>,
    /// 1-based numbers of the lines moved to the quarantine file.
    pub quarantined_lines: Vec<usize>,
    /// Where quarantined lines were appended, byte for byte (one per line).
    pub quarantine_path: Option<PathBuf>,
    /// Copy of the original file, written before it was replaced.
    pub backup_path: Option<PathBuf>,
    /// Whether the file was changed (`false`: nothing to repair, nothing
    /// written).
    pub changed: bool,
}

/// Splits a line holding several complete records into their exact bytes,
/// or `None` when anything on the line is not a record.
fn split_records(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut stream =
        serde_json::Deserializer::from_slice(bytes).into_iter::<serde::de::IgnoredAny>();
    let mut parts = Vec::new();
    let mut start = 0usize;
    while let Some(item) = stream.next() {
        item.ok()?;
        let end = stream.byte_offset();
        let part = bytes.get(start..end)?;
        let trimmed = part.trim_ascii();
        serde_json::from_slice::<AuditRecord>(trimmed).ok()?;
        parts.push(trimmed);
        start = end;
    }
    let rest = bytes.get(start..)?;
    if !rest.iter().all(u8::is_ascii_whitespace) || parts.len() < 2 {
        return None;
    }
    Some(parts)
}

/// A free name `<path><suffix>`, `<path><suffix>.1`, ...
pub(in crate::storage) fn free_name(path: &Path, suffix: &str) -> AuditResult<PathBuf> {
    let base = path.as_os_str().to_os_string();
    for n in 0..10_000u32 {
        let mut name = base.clone();
        name.push(suffix);
        if n > 0 {
            name.push(format!(".{n}"));
        }
        let candidate = PathBuf::from(name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(AuditError::StorageError(format!(
        "{}: no free name for {suffix}",
        path.display()
    )))
}

pub(crate) fn sync_parent(path: &Path) -> AuditResult<()> {
    #[cfg(unix)]
    {
        if let Some(parent) = path.parent() {
            let dir = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            File::open(dir)?.sync_all()?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

pub(in crate::storage) fn write_new_file(path: &Path, bytes: &[u8]) -> AuditResult<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Opens and exclusively locks an existing log, re-opening it if it was
/// replaced in between.
fn open_locked(path: &Path) -> AuditResult<File> {
    for _ in 0..super::REOPEN_ATTEMPTS {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        file.lock()?;
        if still_at_path(&file, path)? {
            return Ok(file);
        }
    }
    Err(AuditError::StorageError(format!(
        "{}: the file kept being replaced",
        path.display()
    )))
}

/// Replaces the locked file at `path` with `content`, keeping a backup of
/// `original` under `backup_suffix`. Returns the backup path.
fn replace_file(
    path: &Path,
    original: &[u8],
    content: &[u8],
    backup_suffix: &str,
) -> AuditResult<PathBuf> {
    let backup = free_name(path, backup_suffix)?;
    write_new_file(&backup, original)?;
    let temp = free_name(path, ".tmp")?;
    if let Err(e) = write_new_file(&temp, content) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(e.into());
    }
    sync_parent(path)?;
    Ok(backup)
}

/// Repairs a JSONL audit log in place and reports what it did.
///
/// * A line that holds several complete records (written by the racy
///   append of releases up to 0.1.6) is split into one line per record,
///   byte for byte.
/// * Every other unreadable line, and an incomplete last line (a torn
///   write), is appended byte for byte to `<path>.quarantine` and removed.
/// * Blank lines are dropped.
///
/// The original file is copied to `<path>.before-repair` (or
/// `.before-repair.1`, ...) before it is replaced. A file that needs no
/// repair is left untouched. Repair does not check the hash chain: run
/// [`crate::AuditTrail::verify_integrity_legacy_v016`] afterwards (a log
/// whose records were joined by concurrent writers usually also contains a
/// fork, which repair does not hide).
///
/// # Errors
///
/// [`AuditError::IoError`] when the file cannot be read, locked or
/// replaced.
pub fn repair_jsonl<P: AsRef<Path>>(path: P) -> AuditResult<JsonlRepairReport> {
    let path = path.as_ref();
    let mut file = open_locked(path)?;
    let mut original = Vec::new();
    file.read_to_end(&mut original)?;

    let mut report = JsonlRepairReport {
        path: path.to_path_buf(),
        lines_read: 0,
        records_kept: 0,
        blank_lines_dropped: 0,
        split_lines: Vec::new(),
        quarantined_lines: Vec::new(),
        quarantine_path: None,
        backup_path: None,
        changed: false,
    };
    let mut kept: Vec<u8> = Vec::with_capacity(original.len());
    let mut quarantine: Vec<u8> = Vec::new();

    let mut chunks: Vec<&[u8]> = original.split(|&b| b == b'\n').collect();
    let ends_with_newline = original.last().is_none_or(|&b| b == b'\n');
    if ends_with_newline {
        // `split` yields an empty chunk after the final newline.
        chunks.pop();
    }
    let last_index = chunks.len().saturating_sub(1);
    for (index, chunk) in chunks.iter().enumerate() {
        let number = index + 1;
        report.lines_read += 1;
        let torn = !ends_with_newline && index == last_index;
        if torn {
            report.quarantined_lines.push(number);
            quarantine.extend_from_slice(chunk);
            quarantine.push(b'\n');
            report.changed = true;
            continue;
        }
        match classify(chunk) {
            Line::Blank => {
                report.blank_lines_dropped += 1;
                report.changed = true;
            }
            Line::Record(_) => {
                kept.extend_from_slice(chunk);
                kept.push(b'\n');
                report.records_kept += 1;
            }
            Line::Unreadable { bytes, .. } => {
                report.changed = true;
                match split_records(bytes) {
                    Some(parts) => {
                        report.split_lines.push(SplitLine {
                            line: number,
                            records: parts.len(),
                        });
                        for part in parts {
                            kept.extend_from_slice(part);
                            kept.push(b'\n');
                            report.records_kept += 1;
                        }
                    }
                    None => {
                        report.quarantined_lines.push(number);
                        quarantine.extend_from_slice(bytes);
                        quarantine.push(b'\n');
                    }
                }
            }
        }
    }

    if report.changed {
        if !quarantine.is_empty() {
            let mut qname = path.as_os_str().to_os_string();
            qname.push(".quarantine");
            let qpath = PathBuf::from(qname);
            let mut q = OpenOptions::new().create(true).append(true).open(&qpath)?;
            q.write_all(&quarantine)?;
            q.sync_all()?;
            report.quarantine_path = Some(qpath);
        }
        report.backup_path = Some(replace_file(path, &original, &kept, ".before-repair")?);
    }
    file.unlock()?;
    Ok(report)
}

/// Re-seals a JSONL audit log in place in the current hash format (see
/// [`crate::chain::migrate_chain`]).
///
/// The log must be fully readable (run [`repair_jsonl`] first) and its chain
/// must verify with [`crate::chain::verify_chain_legacy_v016`]; otherwise
/// nothing is written. The original is copied to `<path>.v016` (or
/// `.v016.1`, ...) before it is replaced; keep it together with the
/// reported old head. A log that is already entirely in the current format
/// is left untouched.
///
/// # Errors
///
/// [`AuditError::StorageError`] for unreadable lines; the verification
/// errors of [`crate::chain::verify_chain_legacy_v016`];
/// [`AuditError::IoError`] when the file cannot be read, locked or replaced.
pub fn migrate_jsonl_file<P: AsRef<Path>>(path: P) -> AuditResult<ChainMigrationReport> {
    let path = path.as_ref();
    let mut file = open_locked(path)?;
    let mut original = Vec::new();
    file.read_to_end(&mut original)?;
    if original.last().is_some_and(|&b| b != b'\n') {
        return Err(AuditError::StorageError(format!(
            "{}: the last line is incomplete; run repair_jsonl first",
            path.display()
        )));
    }
    let mut records = Vec::new();
    for (index, chunk) in original.split(|&b| b == b'\n').enumerate() {
        match classify(chunk) {
            Line::Blank => {}
            Line::Record(record) => records.push(*record),
            Line::Unreadable { reason, .. } => {
                return Err(AuditError::StorageError(format!(
                    "{}: line {} is unreadable ({reason}); run repair_jsonl first",
                    path.display(),
                    index + 1
                )));
            }
        }
    }
    let migration = migrate_chain(&records)?;
    let unchanged = migration
        .records
        .iter()
        .zip(&records)
        .all(|(a, b)| a.record_hash == b.record_hash);
    if !unchanged {
        let mut content = Vec::with_capacity(original.len());
        for record in &migration.records {
            content.extend_from_slice(&serde_json::to_vec(record)?);
            content.push(b'\n');
        }
        replace_file(path, &original, &content, ".v016")?;
    }
    file.unlock()?;
    Ok(migration.report)
}
