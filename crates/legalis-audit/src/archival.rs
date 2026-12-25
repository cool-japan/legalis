//! Archival functionality for audit records.
//!
//! Old records are written to gzip-compressed JSON-lines files, one file per
//! archive (`archive_<archive id>.jsonl.gz`), listed in `archive_index.json`.
//!
//! # Integrity
//!
//! Each archive's `integrity_hash` is `sha256:<hex>`, the plain SHA-256 of
//! the archive file (so `sha256sum` checks it too). It is checked on every
//! read: a changed byte of an archive is detected.
//!
//! The hash lives in the index, so whoever can rewrite the index can forge
//! it. Against that the index is signed: an [`ArchiveManager`] built with
//! [`ArchiveManager::with_signing_key`] signs every index it writes
//! (`legalis_crypto::sign`, hybrid Ed25519 + ML-DSA-65 by default) and
//! refuses to load an index that is unsigned or signed by another key;
//! [`ArchiveManager::open_verified`] reads with the public key only. An
//! index written by [`ArchiveManager::new`] is unsigned (tamper evidence for
//! the archive files only); such a manager refuses to change an index that
//! is signed, so that it cannot drop the signature.
//!
//! The signed index carries a generation counter, raised by every write. A
//! signature cannot show that an index is the newest one: an attacker who
//! keeps an older signed index can put it back. Keep the last
//! [`ArchiveManager::generation`] elsewhere to detect that. A manager itself
//! refuses to write over an index older than the one it knows.
//!
//! # Several managers
//!
//! Every change of the index locks `archive_index.lock`, reads the index
//! again, checks it as when it was opened, applies the change to what is
//! there and writes the result. Managers in several processes can therefore
//! archive into one directory without losing each other's archives; a manager
//! sees the archives of the others after its own next change.
//!
//! # Index format
//!
//! Version 2: `{"format": "legalis-audit-archive-index", "version": 2,
//! "generation": n, "archives": {id: metadata}, "signature": text|null}`.
//! The signature (base64url `legalis_crypto::sign::Signature`) is over the
//! canonical digest under [`crate::contexts::ARCHIVE_INDEX_DOMAIN`] of
//! format, version, generation and archives, under
//! [`crate::contexts::ARCHIVE_INDEX_SIGNATURE_CONTEXT`].
//!
//! 0.1.6 wrote the bare map of archives and a 64-bit polynomial hash
//! (`h = h * 31 + b`, bare hex) that anyone can recompute. Such an index
//! still loads in an unsigned manager; its archives are refused by
//! [`ArchiveManager::retrieve_archive`] with a legacy-hash error
//! ([`AuditError::is_legacy_hash`]) until [`ArchiveManager::migrate_legacy_hashes`]
//! (or [`ArchiveManager::sign_existing_index`]) re-hashes them;
//! [`ArchiveManager::retrieve_archive_legacy_v016`] reads one with the old
//! check.

use crate::contexts::{ARCHIVE_INDEX_DOMAIN, ARCHIVE_INDEX_SIGNATURE_CONTEXT};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::hash::{HashAlgorithm, Hasher};
use legalis_crypto::sign::{PublicKey, Signature, SigningKey};
use oxiarc_deflate::streaming::{GzipStreamDecoder, GzipStreamEncoder};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

/// Archive policy configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivePolicy {
    /// Minimum age of records to archive (in days)
    pub min_age_days: i64,
    /// Archive records by statute ID (specific statutes to archive)
    pub statute_filters: Vec<String>,
    /// Compression level (0-9)
    pub compression_level: u32,
    /// Maximum records per archive file
    pub max_records_per_file: Option<usize>,
}

impl ArchivePolicy {
    /// Creates a new archive policy.
    pub fn new(min_age_days: i64) -> Self {
        Self {
            min_age_days,
            statute_filters: Vec::new(),
            compression_level: 6,
            max_records_per_file: Some(10000),
        }
    }

    /// Sets the compression level (0-9).
    pub fn with_compression(mut self, level: u32) -> Self {
        self.compression_level = level.min(9);
        self
    }

    /// Adds statute ID filters for selective archival.
    pub fn with_statute_filter(mut self, statute_id: String) -> Self {
        self.statute_filters.push(statute_id);
        self
    }

    /// Sets the maximum number of records per archive file.
    pub fn with_max_records(mut self, max: usize) -> Self {
        self.max_records_per_file = Some(max);
        self
    }

    /// Determines if a record should be archived based on this policy.
    /// Reads the wall clock; [`ArchivePolicy::should_archive_at`] takes the
    /// time explicitly.
    pub fn should_archive(&self, record: &AuditRecord) -> bool {
        self.should_archive_at(record, Utc::now())
    }

    /// Determines if a record should be archived at time `now`. A
    /// `min_age_days` beyond what [`chrono::Duration`] can hold saturates (`i64::MAX`:
    /// never archived).
    pub fn should_archive_at(&self, record: &AuditRecord, now: DateTime<Utc>) -> bool {
        let age = now - record.timestamp;
        let min_age = crate::timespan::days(self.min_age_days);

        // Check age requirement
        if age < min_age {
            return false;
        }

        // Check statute filters if any
        if !self.statute_filters.is_empty() {
            return self.statute_filters.contains(&record.statute_id);
        }

        true
    }
}

impl Default for ArchivePolicy {
    fn default() -> Self {
        Self::new(365) // Default: archive records older than 1 year
    }
}

/// The `format` value of a version-2 archive index.
pub const ARCHIVE_INDEX_FORMAT: &str = "legalis-audit-archive-index";

/// The index version written by this release.
pub const ARCHIVE_INDEX_VERSION: u32 = 2;

const INDEX_FILE: &str = "archive_index.json";
const LOCK_FILE: &str = "archive_index.lock";
const CURRENT_PREFIX: &str = "sha256:";

/// Archive metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveMetadata {
    /// Archive ID
    pub archive_id: String,
    /// Creation timestamp
    pub created_at: DateTime<Utc>,
    /// Number of records in this archive
    pub record_count: usize,
    /// Time range of archived records
    pub time_range: (DateTime<Utc>, DateTime<Utc>),
    /// Compression algorithm used
    pub compression: String,
    /// Archive file path
    pub file_path: PathBuf,
    /// SHA-256 of the archive file, `sha256:<hex>` (0.1.6: a polynomial
    /// checksum in bare hex; see the [module documentation](self)).
    pub integrity_hash: String,
}

#[derive(Serialize, Deserialize)]
struct IndexFile {
    format: String,
    version: u32,
    generation: u64,
    archives: BTreeMap<String, ArchiveMetadata>,
    signature: Option<String>,
}

#[derive(Serialize)]
struct SignedView<'a> {
    format: &'a str,
    version: u32,
    generation: u64,
    archives: &'a BTreeMap<String, ArchiveMetadata>,
}

/// The key a manager holds.
enum IndexKey {
    None,
    Signing(SigningKey),
    Verifying(PublicKey),
}

/// Archive manager for handling audit record archival.
pub struct ArchiveManager {
    archive_dir: PathBuf,
    policy: ArchivePolicy,
    metadata_index: HashMap<String, ArchiveMetadata>,
    key: IndexKey,
    generation: u64,
    /// Whether the index on disk was signed when it was loaded or last
    /// written: a manager without a key must not overwrite it unsigned.
    signed_on_disk: bool,
    clock: Arc<dyn Clock>,
}

/// What was found on disk.
struct LoadedIndex {
    archives: HashMap<String, ArchiveMetadata>,
    generation: u64,
    /// Whether there is an index file.
    exists: bool,
    /// `None` for an unsigned or 0.1.6 index.
    signature: Option<(Signature, [u8; 32])>,
}

fn index_digest(
    generation: u64,
    archives: &BTreeMap<String, ArchiveMetadata>,
) -> AuditResult<[u8; 32]> {
    let view = SignedView {
        format: ARCHIVE_INDEX_FORMAT,
        version: ARCHIVE_INDEX_VERSION,
        generation,
        archives,
    };
    canonical_digest(ARCHIVE_INDEX_DOMAIN, &view)
        .map(|d| d.into_bytes())
        .map_err(|e| AuditError::InvalidRecord(format!("archive index cannot be encoded: {e}")))
}

/// SHA-256 of `data` as `sha256:<hex>`.
fn sha256_text(data: &[u8]) -> AuditResult<String> {
    let mut hasher = Hasher::new(HashAlgorithm::Sha256);
    hasher.update(data);
    Ok(hasher.finalize()?.to_string())
}

/// Bare lowercase hex of at most 16 digits: the 0.1.6 `{:x}` of a `u64`.
fn is_legacy_hash_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 16
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The 0.1.6 polynomial checksum, for the legacy read path only.
fn legacy_v016_hash(data: &[u8]) -> String {
    let mut hash: u64 = 0;
    for &byte in data {
        hash = hash.wrapping_mul(31).wrapping_add(u64::from(byte));
    }
    format!("{hash:x}")
}

/// Writes `records` into `file` (at `path`) and returns the hash of the file.
fn write_archive(
    file: std::fs::File,
    path: &Path,
    level: u8,
    records: &[AuditRecord],
) -> AuditResult<String> {
    let mut encoder = GzipStreamEncoder::new(file, level);
    for record in records {
        let json = serde_json::to_string(record)?;
        writeln!(encoder, "{}", json)?;
    }
    let file = encoder.finish()?;
    file.sync_all()?;
    sha256_text(&std::fs::read(path)?)
}

/// Replaces every 0.1.6 checksum in `archives` by the SHA-256 of the file
/// after checking it; returns how many there were.
fn rehash_legacy(archives: &mut HashMap<String, ArchiveMetadata>) -> AuditResult<usize> {
    let mut count = 0;
    for (id, metadata) in archives {
        if !is_legacy_hash_text(&metadata.integrity_hash) {
            continue;
        }
        let data = std::fs::read(&metadata.file_path)?;
        if legacy_v016_hash(&data) != metadata.integrity_hash {
            return Err(AuditError::TamperDetected(format!(
                "Archive {id} failed its 0.1.6 checksum"
            )));
        }
        metadata.integrity_hash = sha256_text(&data)?;
        count += 1;
    }
    Ok(count)
}

fn read_records(data: &[u8]) -> AuditResult<Vec<AuditRecord>> {
    let decoder = GzipStreamDecoder::new(std::io::Cursor::new(data));
    let reader = std::io::BufReader::new(decoder);
    let mut records = Vec::new();
    for line in std::io::BufRead::lines(reader) {
        let line = line?;
        if !line.is_empty() {
            records.push(serde_json::from_str(&line)?);
        }
    }
    Ok(records)
}

impl ArchiveManager {
    /// Creates a manager without a key: archive files are checked against
    /// their SHA-256, but the index itself is not authenticated (see the
    /// [module documentation](self)).
    ///
    /// # Errors
    ///
    /// I/O errors; [`AuditError::SerializationError`] /
    /// [`AuditError::TamperDetected`] for an index that does not parse or
    /// is inconsistent.
    pub fn new<P: AsRef<Path>>(archive_dir: P, policy: ArchivePolicy) -> AuditResult<Self> {
        Self::open(archive_dir.as_ref(), policy, IndexKey::None)
    }

    /// Creates a manager that signs every index it writes with `key`, and
    /// refuses an existing index that is not signed by `key`.
    ///
    /// # Errors
    ///
    /// As [`ArchiveManager::new`]; [`AuditError::TamperDetected`] when an
    /// existing index is unsigned (use [`ArchiveManager::sign_existing_index`]
    /// to adopt one) or its signature does not verify with `key`.
    pub fn with_signing_key<P: AsRef<Path>>(
        archive_dir: P,
        policy: ArchivePolicy,
        key: SigningKey,
    ) -> AuditResult<Self> {
        Self::open(archive_dir.as_ref(), policy, IndexKey::Signing(key))
    }

    /// Opens archives read-only, checking the index signature with `key`.
    /// [`ArchiveManager::archive_records`] is refused (no signing key).
    ///
    /// # Errors
    ///
    /// As [`ArchiveManager::with_signing_key`].
    pub fn open_verified<P: AsRef<Path>>(
        archive_dir: P,
        policy: ArchivePolicy,
        key: PublicKey,
    ) -> AuditResult<Self> {
        Self::open(archive_dir.as_ref(), policy, IndexKey::Verifying(key))
    }

    /// Adopts an unsigned index (0.1.6 or written by
    /// [`ArchiveManager::new`]): re-hashes 0.1.6 archives after checking
    /// their old checksum ([`ArchiveManager::migrate_legacy_hashes`]) and
    /// writes the index signed with `key`. This attests the archives as
    /// they are now, nothing about their past.
    ///
    /// # Errors
    ///
    /// As [`ArchiveManager::new`] and
    /// [`ArchiveManager::migrate_legacy_hashes`];
    /// [`AuditError::TamperDetected`] for an index signed by another key.
    pub fn sign_existing_index<P: AsRef<Path>>(
        archive_dir: P,
        policy: ArchivePolicy,
        key: SigningKey,
    ) -> AuditResult<Self> {
        let archive_dir = archive_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&archive_dir)?;
        let loaded = Self::load(&archive_dir)?;
        let mut manager = Self {
            archive_dir,
            policy,
            signed_on_disk: loaded.signature.is_some(),
            metadata_index: loaded.archives,
            key: IndexKey::Signing(key),
            generation: loaded.generation,
            clock: Arc::new(SystemClock),
        };
        manager.update_index(true, |archives| {
            rehash_legacy(archives)?;
            Ok(((), true))
        })?;
        Ok(manager)
    }

    /// Checks a loaded index against the manager's key; `adopt` accepts an
    /// unsigned one.
    fn authenticate(key: &IndexKey, loaded: &LoadedIndex, adopt: bool) -> AuditResult<()> {
        let public = match key {
            IndexKey::None => return Ok(()),
            IndexKey::Signing(k) => k.public_key(),
            IndexKey::Verifying(k) => k,
        };
        match &loaded.signature {
            None if adopt || !loaded.exists => Ok(()),
            None => Err(AuditError::TamperDetected(
                "the archive index is not signed (adopt it with \
                 ArchiveManager::sign_existing_index)"
                    .into(),
            )),
            Some((signature, digest)) => public
                .verify(ARCHIVE_INDEX_SIGNATURE_CONTEXT, digest, signature)
                .map_err(|_| {
                    AuditError::TamperDetected(
                        "the archive index signature does not verify with this key".into(),
                    )
                }),
        }
    }

    fn open(archive_dir: &Path, policy: ArchivePolicy, key: IndexKey) -> AuditResult<Self> {
        let archive_dir = archive_dir.to_path_buf();
        std::fs::create_dir_all(&archive_dir)?;
        let loaded = Self::load(&archive_dir)?;
        Self::authenticate(&key, &loaded, false)?;
        Ok(Self {
            archive_dir,
            policy,
            signed_on_disk: loaded.signature.is_some(),
            metadata_index: loaded.archives,
            key,
            generation: loaded.generation,
            clock: Arc::new(SystemClock),
        })
    }

    /// Uses `clock` for the archival policy's age check and the archive
    /// creation time.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Whether the index was checked against a key when it was loaded (and
    /// is signed when written).
    #[must_use]
    pub fn is_index_authenticated(&self) -> bool {
        !matches!(self.key, IndexKey::None)
    }

    /// The generation of the index, raised by every write.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Archives records that match the policy.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when no record matches; a "not
    /// configured" error for a manager opened with
    /// [`ArchiveManager::open_verified`], and for a manager without a key
    /// over an index that is signed (it would drop the signature);
    /// [`AuditError::TamperDetected`] when the index on disk is no longer one
    /// this manager would open, or is older than the one it knows; I/O and
    /// encoding errors. The archive file is removed again then.
    pub fn archive_records(&mut self, records: &[AuditRecord]) -> AuditResult<ArchiveMetadata> {
        self.check_writable()?;
        let now = self.clock.now();
        let records_to_archive: Vec<_> = records
            .iter()
            .filter(|r| self.policy.should_archive_at(r, now))
            .cloned()
            .collect();

        let (Some(first), Some(_)) = (records_to_archive.first(), records_to_archive.last()) else {
            return Err(AuditError::InvalidRecord(
                "No records match archival policy".to_string(),
            ));
        };

        let archive_id = uuid::Uuid::new_v4().to_string();
        let timestamp = now;
        let file_name = format!("archive_{archive_id}.jsonl.gz");
        let file_path = self.archive_dir.join(&file_name);

        let mut min_time = first.timestamp;
        let mut max_time = first.timestamp;
        for record in &records_to_archive {
            min_time = min_time.min(record.timestamp);
            max_time = max_time.max(record.timestamp);
        }

        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file_path)?;
        let level = self.policy.compression_level.min(9) as u8;
        // A file that does not get into the index is not left behind.
        let discard = |e: AuditError| {
            if let Err(why) = std::fs::remove_file(&file_path) {
                tracing::warn!("{} was not removed: {why}", file_path.display());
            }
            e
        };
        let integrity_hash =
            write_archive(file, &file_path, level, &records_to_archive).map_err(discard)?;
        let metadata = ArchiveMetadata {
            archive_id: archive_id.clone(),
            created_at: timestamp,
            record_count: records_to_archive.len(),
            time_range: (min_time, max_time),
            compression: "gzip".to_string(),
            file_path: file_path.clone(),
            integrity_hash,
        };

        self.update_index(false, |archives| {
            archives.insert(archive_id, metadata.clone());
            Ok(((), true))
        })
        .map_err(discard)?;

        tracing::info!(
            "Archived {} records to {}",
            records_to_archive.len(),
            file_name
        );

        Ok(metadata)
    }

    /// Refuses writes that would drop or lack the index signature.
    fn check_writable(&self) -> AuditResult<()> {
        match self.key {
            IndexKey::Verifying(_) => Err(AuditError::not_configured(
                "archive index signing key (the manager was opened read-only)",
            )),
            IndexKey::None if self.signed_on_disk => Err(AuditError::not_configured(
                "archive index signing key: the existing index is signed; open it with \
                 ArchiveManager::with_signing_key to change it",
            )),
            _ => Ok(()),
        }
    }

    fn metadata(&self, archive_id: &str) -> AuditResult<&ArchiveMetadata> {
        self.metadata_index
            .get(archive_id)
            .ok_or_else(|| AuditError::InvalidRecord(format!("Archive not found: {}", archive_id)))
    }

    /// Reads an archive's bytes and checks them against its SHA-256.
    fn checked_bytes(metadata: &ArchiveMetadata) -> AuditResult<Vec<u8>> {
        if !metadata.integrity_hash.starts_with(CURRENT_PREFIX) {
            return Err(if is_legacy_hash_text(&metadata.integrity_hash) {
                AuditError::legacy_hash(format!(
                    "archive {} carries a 0.1.6 checksum; read it with \
                     retrieve_archive_legacy_v016 or re-hash it with migrate_legacy_hashes",
                    metadata.archive_id
                ))
            } else {
                AuditError::InvalidRecord(format!(
                    "archive {} has an unrecognised integrity hash",
                    metadata.archive_id
                ))
            });
        }
        let data = std::fs::read(&metadata.file_path)?;
        if sha256_text(&data)? != metadata.integrity_hash {
            return Err(AuditError::TamperDetected(format!(
                "Archive {} failed integrity check",
                metadata.archive_id
            )));
        }
        Ok(data)
    }

    /// Retrieves records from a specific archive after checking its
    /// SHA-256. The file is read once, so what is checked is what is
    /// decoded.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when the file does not match its
    /// hash; a legacy-hash error for a 0.1.6 archive; I/O and decoding
    /// errors.
    pub fn retrieve_archive(&self, archive_id: &str) -> AuditResult<Vec<AuditRecord>> {
        read_records(&Self::checked_bytes(self.metadata(archive_id)?)?)
    }

    /// Read path for 0.1.6 archives: checks the 0.1.6 polynomial checksum
    /// (NOT tamper-evident: anyone can recompute it) and reads the records.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the archive is not a 0.1.6
    /// archive; [`AuditError::TamperDetected`] when the checksum differs.
    pub fn retrieve_archive_legacy_v016(&self, archive_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let metadata = self.metadata(archive_id)?;
        if !is_legacy_hash_text(&metadata.integrity_hash) {
            return Err(AuditError::InvalidRecord(format!(
                "archive {archive_id} is not a 0.1.6 archive"
            )));
        }
        let data = std::fs::read(&metadata.file_path)?;
        if legacy_v016_hash(&data) != metadata.integrity_hash {
            return Err(AuditError::TamperDetected(format!(
                "Archive {} failed its 0.1.6 checksum",
                archive_id
            )));
        }
        read_records(&data)
    }

    /// Re-hashes every 0.1.6 archive with SHA-256 after checking its 0.1.6
    /// checksum, writes the index and returns how many were re-hashed.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when an old checksum does not match
    /// (nothing is changed then); a "not configured" error for a read-only
    /// manager; I/O errors.
    pub fn migrate_legacy_hashes(&mut self) -> AuditResult<usize> {
        self.check_writable()?;
        self.update_index(false, |archives| {
            let count = rehash_legacy(archives)?;
            Ok((count, count > 0))
        })
    }

    /// Lists all available archives.
    pub fn list_archives(&self) -> Vec<&ArchiveMetadata> {
        self.metadata_index.values().collect()
    }

    /// Searches archives by time range.
    pub fn find_archives_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Vec<&ArchiveMetadata> {
        self.metadata_index
            .values()
            .filter(|m| {
                let (archive_start, archive_end) = m.time_range;
                // Check if ranges overlap
                !(archive_end < start || archive_start > end)
            })
            .collect()
    }

    /// Verifies the SHA-256 of every archive.
    ///
    /// # Errors
    ///
    /// As [`ArchiveManager::retrieve_archive`], for the first archive that
    /// fails.
    pub fn verify_all_archives(&self) -> AuditResult<bool> {
        for metadata in self.metadata_index.values() {
            Self::checked_bytes(metadata)?;
        }
        Ok(true)
    }

    /// Loads the index from disk (either format), without checking a key.
    fn load(archive_dir: &Path) -> AuditResult<LoadedIndex> {
        let index_path = archive_dir.join(INDEX_FILE);
        if !index_path.exists() {
            return Ok(LoadedIndex {
                archives: HashMap::new(),
                generation: 0,
                exists: false,
                signature: None,
            });
        }
        let data = std::fs::read_to_string(&index_path)?;
        let value: serde_json::Value = serde_json::from_str(&data)?;
        let loaded = if value.get("format").and_then(serde_json::Value::as_str)
            == Some(ARCHIVE_INDEX_FORMAT)
        {
            let index: IndexFile = serde_json::from_value(value)?;
            if index.version != ARCHIVE_INDEX_VERSION {
                return Err(AuditError::InvalidRecord(format!(
                    "archive index version {} is not supported",
                    index.version
                )));
            }
            let signature = match &index.signature {
                Some(text) => {
                    let signature = Signature::from_str(text).map_err(|_| {
                        AuditError::TamperDetected(
                            "the archive index signature is malformed".into(),
                        )
                    })?;
                    Some((signature, index_digest(index.generation, &index.archives)?))
                }
                None => None,
            };
            LoadedIndex {
                archives: index.archives.into_iter().collect(),
                generation: index.generation,
                exists: true,
                signature,
            }
        } else {
            LoadedIndex {
                archives: serde_json::from_value(value)?,
                generation: 0,
                exists: true,
                signature: None,
            }
        };
        if let Some((key, m)) = loaded.archives.iter().find(|(k, m)| **k != m.archive_id) {
            return Err(AuditError::TamperDetected(format!(
                "archive index entry {key} describes archive {}",
                m.archive_id
            )));
        }
        Ok(loaded)
    }

    /// Changes the index on disk: under the lock, reads it again, checks it
    /// ([`Self::authenticate`]) and that it is not older than the one this
    /// manager knows, applies `change` (which returns its result and whether
    /// to write) and writes it. This manager changes only when that worked.
    fn update_index<T>(
        &mut self,
        adopt: bool,
        change: impl FnOnce(&mut HashMap<String, ArchiveMetadata>) -> AuditResult<(T, bool)>,
    ) -> AuditResult<T> {
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.archive_dir.join(LOCK_FILE))?;
        lock.lock()?;
        let loaded = Self::load(&self.archive_dir)?;
        self.signed_on_disk = self.signed_on_disk || loaded.signature.is_some();
        self.check_writable()?;
        Self::authenticate(&self.key, &loaded, adopt)?;
        let sorted = |archives: &HashMap<String, ArchiveMetadata>| -> BTreeMap<_, _> {
            archives
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };
        if loaded.generation < self.generation {
            return Err(AuditError::TamperDetected(format!(
                "the archive index on disk has generation {}, but generation {} was written",
                loaded.generation, self.generation
            )));
        }
        if loaded.generation == self.generation
            && index_digest(0, &sorted(&loaded.archives))?
                != index_digest(0, &sorted(&self.metadata_index))?
        {
            return Err(AuditError::TamperDetected(format!(
                "the archive index on disk is not the known one of generation {}",
                self.generation
            )));
        }
        let mut archives = loaded.archives;
        let (value, write) = change(&mut archives)?;
        let mut generation = loaded.generation;
        if write {
            generation = generation.checked_add(1).ok_or_else(|| {
                AuditError::InvalidRecord("the archive index has no generation left".into())
            })?;
            self.write_index(generation, sorted(&archives))?;
        }
        self.metadata_index = archives;
        self.generation = generation;
        self.signed_on_disk = if write {
            matches!(self.key, IndexKey::Signing(_))
        } else {
            loaded.signature.is_some()
        };
        Ok(value)
    }

    /// Writes the index (version 2) through a temporary file and a rename,
    /// signed when the manager holds a signing key.
    fn write_index(
        &self,
        generation: u64,
        archives: BTreeMap<String, ArchiveMetadata>,
    ) -> AuditResult<()> {
        let signature = match &self.key {
            IndexKey::Signing(key) => {
                let digest = index_digest(generation, &archives)?;
                Some(
                    key.sign(ARCHIVE_INDEX_SIGNATURE_CONTEXT, &digest)?
                        .to_string(),
                )
            }
            IndexKey::None | IndexKey::Verifying(_) => None,
        };
        let index = IndexFile {
            format: ARCHIVE_INDEX_FORMAT.to_string(),
            version: ARCHIVE_INDEX_VERSION,
            generation,
            archives,
            signature,
        };
        let data = serde_json::to_string_pretty(&index)?;
        let index_path = self.archive_dir.join(INDEX_FILE);
        let temp_path = self
            .archive_dir
            .join(format!("{INDEX_FILE}.{}.tmp", uuid::Uuid::new_v4()));
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)?;
            file.write_all(data.as_bytes())?;
            file.sync_all()?;
        }
        if let Err(e) = std::fs::rename(&temp_path, &index_path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e.into());
        }
        // The new index is in place: only its survival of a power loss is open.
        if let Err(e) = crate::storage::jsonl::repair::sync_parent(&index_path) {
            tracing::warn!("{} was not synced: {e}", self.archive_dir.display());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use chrono::{Duration, TimeZone};
    use legalis_core::clock::FixedClock;
    use std::collections::HashMap;
    use uuid::Uuid;

    /// The fixed "now" of these tests.
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0)
            .single()
            .expect("time")
    }

    fn clock() -> Arc<dyn Clock> {
        Arc::new(FixedClock::new(now()))
    }

    #[test]
    fn test_archive_policy() {
        let policy = ArchivePolicy::new(30);

        // Recent record should not be archived
        let recent_record = create_test_record(now());
        assert!(!policy.should_archive_at(&recent_record, now()));

        // Old record should be archived
        let old_record = create_test_record(now() - Duration::days(60));
        assert!(policy.should_archive_at(&old_record, now()));
    }

    #[test]
    fn test_archive_with_statute_filter() {
        let policy = ArchivePolicy::new(30).with_statute_filter("statute-1".to_string());

        let old_record = create_test_record_with_statute(now() - Duration::days(60), "statute-1");
        assert!(policy.should_archive_at(&old_record, now()));

        let other_old_record =
            create_test_record_with_statute(now() - Duration::days(60), "statute-2");
        assert!(!policy.should_archive_at(&other_old_record, now()));
    }

    #[test]
    fn test_archive_manager() {
        let temp_dir = std::env::temp_dir().join(format!("audit_archive_{}", Uuid::new_v4()));
        let policy = ArchivePolicy::new(30);
        let mut manager = ArchiveManager::new(&temp_dir, policy)
            .unwrap()
            .with_clock(clock());

        // Create old records
        let records: Vec<_> = (0..5)
            .map(|i| {
                create_test_record_with_statute(
                    now() - Duration::days(60),
                    &format!("statute-{}", i),
                )
            })
            .collect();

        // Archive records
        let metadata = manager.archive_records(&records).unwrap();
        assert_eq!(metadata.record_count, 5);

        // Retrieve archived records
        let retrieved = manager.retrieve_archive(&metadata.archive_id).unwrap();
        assert_eq!(retrieved.len(), 5);

        // Verify all archives
        assert!(manager.verify_all_archives().unwrap());

        // Cleanup
        std::fs::remove_dir_all(&temp_dir).ok();
    }

    #[test]
    fn test_archive_time_range_search() {
        let temp_dir = std::env::temp_dir().join(format!("audit_archive_{}", Uuid::new_v4()));
        let policy = ArchivePolicy::new(30);
        let mut manager = ArchiveManager::new(&temp_dir, policy)
            .unwrap()
            .with_clock(clock());

        // Create records in different time ranges
        let old_records: Vec<_> = (0..3)
            .map(|_| create_test_record(now() - Duration::days(90)))
            .collect();
        let very_old_records: Vec<_> = (0..2)
            .map(|_| create_test_record(now() - Duration::days(180)))
            .collect();

        manager.archive_records(&old_records).unwrap();
        manager.archive_records(&very_old_records).unwrap();

        // Search by time range
        let start = now() - Duration::days(100);
        let end = now() - Duration::days(80);
        let found = manager.find_archives_by_time_range(start, end);
        assert_eq!(found.len(), 1);

        // Cleanup
        std::fs::remove_dir_all(&temp_dir).ok();
    }

    fn temp_archive_dir() -> PathBuf {
        std::env::temp_dir().join(format!("audit_archive_{}", Uuid::new_v4()))
    }

    fn old_records(n: usize) -> Vec<AuditRecord> {
        (0..n)
            .map(|_| create_test_record(now() - Duration::days(60)))
            .collect()
    }

    fn signing_key() -> SigningKey {
        SigningKey::generate(legalis_crypto::sign::SignatureAlgorithm::Ed25519).expect("key")
    }

    #[test]
    fn hash_helpers_match_independent_values() {
        // python3: hashlib.sha256(b"abc"); h = h * 31 + b over b"abc".
        assert_eq!(
            sha256_text(b"abc").expect("hash"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(legacy_v016_hash(b"abc"), "17862");
    }

    #[test]
    fn integrity_hash_is_the_sha256_of_the_file_and_a_flipped_byte_is_detected() {
        let dir = temp_archive_dir();
        let mut manager = ArchiveManager::new(&dir, ArchivePolicy::new(30))
            .expect("manager")
            .with_clock(clock());
        let metadata = manager.archive_records(&old_records(3)).expect("archive");
        let bytes = std::fs::read(&metadata.file_path).expect("read");
        assert_eq!(
            metadata.integrity_hash,
            format!("sha256:{}", legalis_crypto::hash::sha256(&bytes).to_hex())
        );
        assert_eq!(
            manager
                .retrieve_archive(&metadata.archive_id)
                .expect("read")
                .len(),
            3
        );
        let mut flipped = bytes.clone();
        flipped[bytes.len() / 2] ^= 0x01;
        std::fs::write(&metadata.file_path, &flipped).expect("write");
        assert!(matches!(
            manager.retrieve_archive(&metadata.archive_id),
            Err(AuditError::TamperDetected(_))
        ));
        assert!(manager.verify_all_archives().is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn two_archives_in_the_same_second_do_not_overwrite_each_other() {
        let dir = temp_archive_dir();
        let mut manager = ArchiveManager::new(&dir, ArchivePolicy::new(30))
            .expect("manager")
            .with_clock(clock());
        let a = manager.archive_records(&old_records(2)).expect("archive");
        let b = manager.archive_records(&old_records(3)).expect("archive");
        assert_ne!(a.file_path, b.file_path);
        assert_eq!(manager.retrieve_archive(&a.archive_id).expect("a").len(), 2);
        assert_eq!(manager.retrieve_archive(&b.archive_id).expect("b").len(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_forged_index_is_rejected_when_a_key_is_configured() {
        let dir = temp_archive_dir();
        let key = signing_key();
        let public = key.public_key().clone();
        let mut manager = ArchiveManager::with_signing_key(&dir, ArchivePolicy::new(30), key)
            .expect("manager")
            .with_clock(clock());
        let metadata = manager.archive_records(&old_records(2)).expect("archive");
        assert!(manager.is_index_authenticated());
        let generation = manager.generation();
        drop(manager);

        // The verifier opens it with the public key only.
        let reader = ArchiveManager::open_verified(&dir, ArchivePolicy::new(30), public.clone())
            .expect("open");
        assert_eq!(
            reader
                .retrieve_archive(&metadata.archive_id)
                .expect("read")
                .len(),
            2
        );
        assert_eq!(reader.generation(), generation);
        let mut reader = reader;
        assert!(
            reader
                .archive_records(&old_records(1))
                .unwrap_err()
                .is_not_configured()
        );

        // An attacker replaces the archive and fixes up the hash in the index.
        let forged_data = b"forged".to_vec();
        std::fs::write(&metadata.file_path, &forged_data).expect("write");
        let index_path = dir.join(INDEX_FILE);
        let text = std::fs::read_to_string(&index_path).expect("index");
        let forged_index = text.replace(
            &metadata.integrity_hash,
            &sha256_text(&forged_data).expect("hash"),
        );
        std::fs::write(&index_path, forged_index).expect("write");
        assert!(matches!(
            ArchiveManager::open_verified(&dir, ArchivePolicy::new(30), public.clone()),
            Err(AuditError::TamperDetected(_))
        ));
        // Another key's index is refused too, and so is an unsigned one.
        assert!(
            ArchiveManager::with_signing_key(&dir, ArchivePolicy::new(30), signing_key()).is_err()
        );
        let unsigned_dir = temp_archive_dir();
        ArchiveManager::new(&unsigned_dir, ArchivePolicy::new(30))
            .expect("manager")
            .with_clock(clock())
            .archive_records(&old_records(1))
            .expect("archive");
        assert!(
            ArchiveManager::open_verified(&unsigned_dir, ArchivePolicy::new(30), public).is_err()
        );
        let adopted = ArchiveManager::sign_existing_index(
            &unsigned_dir,
            ArchivePolicy::new(30),
            signing_key(),
        )
        .expect("adopt");
        assert!(adopted.is_index_authenticated());
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&unsigned_dir).ok();
    }

    #[test]
    fn a_manager_without_a_key_does_not_drop_the_signature_of_an_index() {
        let dir = temp_archive_dir();
        let key = signing_key();
        let public = key.public_key().clone();
        ArchiveManager::with_signing_key(&dir, ArchivePolicy::new(30), key)
            .expect("manager")
            .with_clock(clock())
            .archive_records(&old_records(2))
            .expect("archive");
        let before = std::fs::read(dir.join(INDEX_FILE)).expect("index");
        let mut keyless = ArchiveManager::new(&dir, ArchivePolicy::new(30))
            .expect("manager")
            .with_clock(clock());
        assert!(!keyless.is_index_authenticated());
        assert!(
            keyless
                .archive_records(&old_records(1))
                .unwrap_err()
                .is_not_configured()
        );
        assert!(
            keyless
                .migrate_legacy_hashes()
                .unwrap_err()
                .is_not_configured()
        );
        assert_eq!(std::fs::read(dir.join(INDEX_FILE)).expect("index"), before);
        assert_eq!(
            std::fs::read_dir(&dir).expect("dir").count(),
            3, // the archive, the index and its lock file
            "no orphan archive file is left behind"
        );
        assert!(ArchiveManager::open_verified(&dir, ArchivePolicy::new(30), public).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A signed archive directory, made once: (index bytes, public key).
    fn signed_index() -> &'static (Vec<u8>, PublicKey) {
        static INDEX: std::sync::OnceLock<(Vec<u8>, PublicKey)> = std::sync::OnceLock::new();
        INDEX.get_or_init(|| {
            let dir = temp_archive_dir();
            let key = SigningKey::from_ed25519_seed(&[7; 32]).expect("key");
            let public = key.public_key().clone();
            let mut manager = ArchiveManager::with_signing_key(&dir, ArchivePolicy::new(30), key)
                .expect("manager")
                .with_clock(clock());
            manager.archive_records(&old_records(2)).expect("archive");
            manager.archive_records(&old_records(1)).expect("archive");
            let bytes = std::fs::read(dir.join(INDEX_FILE)).expect("index");
            std::fs::remove_dir_all(&dir).ok();
            (bytes, public)
        })
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

        #[test]
        fn mutated_signed_indexes_never_open(
            position in 0usize..1_000_000,
            replacement in proptest::sample::select(
                b"0aZ9:,{}[]\"-_x".to_vec()
            ),
        ) {
            let (bytes, public) = signed_index();
            let i = position % bytes.len();
            proptest::prop_assume!(bytes[i] != replacement);
            let mut mutated = bytes.clone();
            mutated[i] = replacement;
            let dir = temp_archive_dir();
            std::fs::create_dir_all(&dir).expect("dir");
            std::fs::write(dir.join(INDEX_FILE), &mutated).expect("write");
            let opened = ArchiveManager::open_verified(&dir, ArchivePolicy::new(30), public.clone());
            let keyless = ArchiveManager::new(&dir, ArchivePolicy::new(30));
            std::fs::remove_dir_all(&dir).ok();
            proptest::prop_assert!(opened.is_err(), "mutation at byte {i} accepted");
            drop(keyless);
        }
    }

    #[test]
    fn indexes_and_archives_written_by_016_are_read_and_migrated() {
        let dir = temp_archive_dir();
        std::fs::create_dir_all(&dir).expect("dir");
        // A 0.1.6 archive: gzip JSON lines, polynomial checksum, bare map index.
        let path = dir.join("archive_20240101_000000.jsonl.gz");
        let file = std::fs::File::create(&path).expect("create");
        let mut encoder = GzipStreamEncoder::new(file, 6);
        for record in old_records(2) {
            writeln!(encoder, "{}", serde_json::to_string(&record).expect("json")).expect("write");
        }
        encoder.finish().expect("finish");
        let data = std::fs::read(&path).expect("read");
        let metadata = ArchiveMetadata {
            archive_id: "legacy-1".into(),
            created_at: now(),
            record_count: 2,
            time_range: (now(), now()),
            compression: "gzip".into(),
            file_path: path.clone(),
            integrity_hash: legacy_v016_hash(&data),
        };
        let mut map = HashMap::new();
        map.insert("legacy-1".to_string(), metadata);
        std::fs::write(
            dir.join(INDEX_FILE),
            serde_json::to_string_pretty(&map).expect("json"),
        )
        .expect("write");

        let mut manager = ArchiveManager::new(&dir, ArchivePolicy::new(30))
            .expect("manager")
            .with_clock(clock());
        assert!(
            manager
                .retrieve_archive("legacy-1")
                .unwrap_err()
                .is_legacy_hash()
        );
        assert_eq!(
            manager
                .retrieve_archive_legacy_v016("legacy-1")
                .expect("read")
                .len(),
            2
        );
        assert_eq!(manager.migrate_legacy_hashes().expect("migrate"), 1);
        assert_eq!(manager.retrieve_archive("legacy-1").expect("read").len(), 2);
        assert!(manager.retrieve_archive_legacy_v016("legacy-1").is_err());
        // The migrated index is version 2.
        let text = std::fs::read_to_string(dir.join(INDEX_FILE)).expect("index");
        assert!(text.contains(ARCHIVE_INDEX_FORMAT));
        std::fs::remove_dir_all(&dir).ok();
    }

    fn create_test_record(timestamp: DateTime<Utc>) -> AuditRecord {
        create_test_record_with_statute(timestamp, "test-statute")
    }

    fn create_test_record_with_statute(timestamp: DateTime<Utc>, statute_id: &str) -> AuditRecord {
        let mut record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            statute_id.to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        record.timestamp = timestamp;
        record
    }
}
