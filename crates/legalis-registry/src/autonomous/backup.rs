//! Backup verification by restoration, for [`super::BackupVerifier`].
//!
//! A registry backup is the JSON document of
//! [`crate::StatuteRegistry::export_backup`], optionally gzip-compressed
//! ([`crate::StatuteRegistry::export_compressed_backup`], feature
//! `compression`). Verifying one means:
//!
//! 1. integrity: the byte length equals [`super::BackupMetadata::size_bytes`]
//!    and the SHA-256 of the bytes equals [`super::BackupMetadata::checksum`]
//!    (written `sha256:<64 hex>` or as the 64 hex digits alone, either case;
//!    [`backup_checksum`] produces the first form);
//! 2. restoration: the bytes are decompressed (at most
//!    [`MAX_RESTORED_BACKUP_BYTES`]), parsed, and restored into a fresh,
//!    empty [`crate::StatuteRegistry`]; every restored entry must hold the
//!    statute of the backup, compared by canonical content digest
//!    ([`crate::crypto_contexts::statute_content_digest`]), and, when a
//!    [`BackupManifest`] recorded at backup time is given, the restored
//!    registry must hold exactly the statutes of the manifest with the same
//!    digests;
//! 3. completeness: the restored registry holds as many statutes as
//!    [`super::BackupMetadata::record_count`] and as the backup's own
//!    metadata states (duplicate ids collapse on restore and are caught
//!    here).
//!
//! Statutes that fail [`legalis_core::Statute::validate`] are reported as
//! errors as well.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::crypto_contexts::statute_content_digest;
use crate::error::{ServiceError, ServiceResult};
use crate::{RegistryBackup, StatuteEntry, StatuteRegistry};

/// Largest backup, compressed or not, that is verified.
pub const MAX_BACKUP_BYTES: usize = 256 * 1024 * 1024;
/// Largest decompressed backup document that is restored.
pub const MAX_RESTORED_BACKUP_BYTES: usize = 256 * 1024 * 1024;
/// Version of the [`BackupManifest`] format.
pub const BACKUP_MANIFEST_VERSION: u32 = 1;

/// The checksum text of `bytes`: `sha256:<64 lowercase hex digits>`.
#[must_use]
pub fn backup_checksum(bytes: &[u8]) -> String {
    format!("sha256:{}", legalis_crypto::hash::sha256(bytes).to_hex())
}

/// The 64 lowercase hex digits of a checksum text, if it has a supported
/// form.
fn checksum_hex(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hex.to_ascii_lowercase())
}

/// The statutes a backup held when it was made, by canonical content
/// digest; recorded beside the backup so that verification can tell a
/// faithful restore from one that lost or altered statutes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    /// Format version ([`BACKUP_MANIFEST_VERSION`]).
    pub format_version: u32,
    /// Statute id to `sha256:<hex>` content digest.
    pub digests: BTreeMap<String, String>,
}

impl BackupManifest {
    /// The manifest of the statutes currently in `registry`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when a statute cannot be digested.
    pub fn of_registry(registry: &StatuteRegistry) -> ServiceResult<Self> {
        Self::of_entries(registry.list())
    }

    /// The manifest of the statutes in `backup`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when a statute cannot be digested or
    /// two entries share an id.
    pub fn of_backup(backup: &RegistryBackup) -> ServiceResult<Self> {
        Self::of_entries(backup.statutes.iter())
    }

    fn of_entries<'a>(entries: impl IntoIterator<Item = &'a StatuteEntry>) -> ServiceResult<Self> {
        let mut digests = BTreeMap::new();
        for entry in entries {
            let digest = statute_content_digest(entry)?.to_string();
            if digests.insert(entry.statute.id.clone(), digest).is_some() {
                return Err(ServiceError::invalid(format!(
                    "statute {} appears twice",
                    entry.statute.id
                )));
            }
        }
        Ok(Self {
            format_version: BACKUP_MANIFEST_VERSION,
            digests,
        })
    }
}

/// What the integrity, restoration and completeness checks found.
#[derive(Debug, Default)]
pub(super) struct Findings {
    pub(super) integrity: bool,
    pub(super) restored: bool,
    pub(super) complete: bool,
    pub(super) errors: Vec<String>,
}

fn decompress(bytes: &[u8]) -> ServiceResult<Vec<u8>> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        if bytes.len() > MAX_RESTORED_BACKUP_BYTES {
            return Err(ServiceError::invalid(format!(
                "backup document exceeds {MAX_RESTORED_BACKUP_BYTES} bytes"
            )));
        }
        return Ok(bytes.to_vec());
    }
    gunzip(bytes, MAX_RESTORED_BACKUP_BYTES)
}

/// Decompresses a gzip backup of at most `max_bytes` (decompressed); a
/// larger one is refused before more than that is held in memory.
#[cfg(feature = "compression")]
pub(crate) fn gunzip(bytes: &[u8], max_bytes: usize) -> ServiceResult<Vec<u8>> {
    use std::io::Read;
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let mut reader = oxiarc_deflate::InflateReader::gzip(bytes)
        .multi_member(true)
        .with_max_output(limit)
        .take(limit.saturating_add(1));
    let mut out = Vec::new();
    reader
        .read_to_end(&mut out)
        .map_err(|e| ServiceError::invalid(format!("backup does not decompress: {e}")))?;
    if out.len() > max_bytes {
        return Err(ServiceError::invalid(format!(
            "decompressed backup exceeds {max_bytes} bytes"
        )));
    }
    Ok(out)
}

#[cfg(not(feature = "compression"))]
fn gunzip(_bytes: &[u8], _max_bytes: usize) -> ServiceResult<Vec<u8>> {
    Err(ServiceError::unsupported(
        "gzip-compressed backups (enable the `compression` feature of legalis-registry)",
    ))
}

/// Runs the three checks on `bytes` against the declared size, checksum
/// and record count.
pub(super) fn verify(
    size_bytes: u64,
    checksum: &str,
    record_count: usize,
    bytes: &[u8],
    manifest: Option<&BackupManifest>,
) -> Findings {
    let mut findings = Findings::default();

    // 1. Integrity.
    let actual_size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let size_ok = actual_size == size_bytes;
    if !size_ok {
        findings.errors.push(format!(
            "Size mismatch: expected {size_bytes} bytes, got {actual_size}"
        ));
    }
    let actual = legalis_crypto::hash::sha256(bytes).to_hex();
    let checksum_ok = match checksum_hex(checksum) {
        Some(expected) => {
            let ok = expected == actual;
            if !ok {
                findings.errors.push(format!(
                    "Checksum mismatch: expected sha256:{expected}, got sha256:{actual}"
                ));
            }
            ok
        }
        None => {
            findings.errors.push(format!(
                "Unsupported checksum {checksum:?}: expected sha256:<64 hex digits>"
            ));
            false
        }
    };
    findings.integrity = size_ok && checksum_ok;

    if bytes.len() > MAX_BACKUP_BYTES {
        findings.errors.push(format!(
            "Backup exceeds {MAX_BACKUP_BYTES} bytes; not restored"
        ));
        return findings;
    }

    // 2. Restoration into a fresh registry.
    let backup = match decompress(bytes).and_then(|document| {
        serde_json::from_slice::<RegistryBackup>(&document)
            .map_err(|e| ServiceError::invalid(format!("backup does not parse: {e}")))
    }) {
        Ok(backup) => backup,
        Err(err) => {
            findings.errors.push(format!("Restoration failed: {err}"));
            return findings;
        }
    };
    let declared_count = backup.metadata.statute_count;
    let expected: Vec<(String, ServiceResult<String>)> = backup
        .statutes
        .iter()
        .map(|entry| {
            (
                entry.statute.id.clone(),
                statute_content_digest(entry).map(|d| d.to_string()),
            )
        })
        .collect();
    for entry in &backup.statutes {
        let problems = entry.statute.validate();
        if !problems.is_empty() {
            findings.errors.push(format!(
                "Statute {} does not validate: {}",
                entry.statute.id,
                problems
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
    }
    let in_backup = backup.statutes.len();
    let mut registry = StatuteRegistry::new();
    if let Err(err) = registry.restore_from_backup(backup) {
        findings.errors.push(format!("Restoration failed: {err}"));
        return findings;
    }
    let restored_digests = match BackupManifest::of_registry(&registry) {
        Ok(manifest) => manifest.digests,
        Err(err) => {
            findings
                .errors
                .push(format!("Restored statutes cannot be digested: {err}"));
            return findings;
        }
    };
    let mut restored_ok = true;
    for (id, digest) in &expected {
        match (digest, restored_digests.get(id)) {
            (Ok(expected), Some(restored)) if expected == restored => {}
            (Ok(_), Some(_)) => {
                restored_ok = false;
                findings
                    .errors
                    .push(format!("Statute {id} differs after restoration"));
            }
            (Ok(_), None) => {
                restored_ok = false;
                findings
                    .errors
                    .push(format!("Statute {id} is missing after restoration"));
            }
            (Err(err), _) => {
                restored_ok = false;
                findings
                    .errors
                    .push(format!("Statute {id} cannot be digested: {err}"));
            }
        }
    }
    if let Some(manifest) = manifest {
        for (id, digest) in &manifest.digests {
            match restored_digests.get(id) {
                Some(restored) if restored == digest => {}
                Some(_) => {
                    restored_ok = false;
                    findings
                        .errors
                        .push(format!("Statute {id} differs from the manifest"));
                }
                None => {
                    restored_ok = false;
                    findings
                        .errors
                        .push(format!("Statute {id} of the manifest was not restored"));
                }
            }
        }
        for id in restored_digests.keys() {
            if !manifest.digests.contains_key(id) {
                restored_ok = false;
                findings
                    .errors
                    .push(format!("Statute {id} is not in the manifest"));
            }
        }
    }
    findings.restored = restored_ok;

    // 3. Completeness.
    let restored = restored_digests.len();
    let mut complete = true;
    if restored != record_count {
        complete = false;
        findings.errors.push(format!(
            "Record count mismatch: expected {record_count}, restored {restored}"
        ));
    }
    if restored != declared_count || restored != in_backup {
        complete = false;
        findings.errors.push(format!(
            "The backup declares {declared_count} statutes and lists {in_backup}, but \
             {restored} were restored"
        ));
    }
    findings.complete = complete;
    findings
}
