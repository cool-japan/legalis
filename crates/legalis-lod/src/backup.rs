//! Backups of a graph that can be restored.
//!
//! A backup is two files: the data, and a manifest with their sizes and
//! SHA-256 digests. With [`BackupConfig::incremental`] the data holds only
//! the difference to the latest backup, whose manifest is named by its
//! digest; after 32 of those a full one follows. A restored graph is exactly
//! the list of triples that was backed up: spelling, order and duplicates
//! included.
//!
//! [`BackupManager::restore`] recomputes every digest on the way. That finds
//! damage. It finds a forgery only when you keep the digest that
//! [`BackupManager::create`] returned somewhere else and pass it: whoever
//! can write to the storage can also write a new manifest.
//!
//! The storage is a directory ([`LocalStorage`]), or with one of the
//! features `backup-s3`, `backup-azure` and `backup-gcs` an object store
//! (`BlobStorage`). Operations on a directory do not wait for anything, so
//! [`run_local`] carries them out without an async runtime.
//!
//! ```
//! use legalis_lod::backup::{BackupManager, run_local};
//! use legalis_lod::enterprise_deployment::BackupConfig;
//! use legalis_lod::{RdfValue, Triple};
//!
//! let directory = tempfile::tempdir()?;
//! let config = BackupConfig {
//!     storage_location: directory.path().display().to_string(),
//!     ..BackupConfig::default()
//! };
//! let graph = vec![Triple {
//!     subject: "https://law.example/1".into(),
//!     predicate: "eli:title".into(),
//!     object: RdfValue::string("Data Act"),
//! }];
//! let backups = BackupManager::local(config)?;
//! let created = run_local(backups.create("production", "2026-01", &graph))?;
//! assert_eq!(created.backup.triple_count, 1);
//! let digest = created.manifest_sha256.as_str();
//! let restored = run_local(backups.restore("production", "2026-01", Some(digest)))?;
//! assert_eq!(restored, graph);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#[cfg(any(
    feature = "backup-s3",
    feature = "backup-azure",
    feature = "backup-gcs"
))]
mod blob;
mod local;
#[cfg(test)]
mod tests;

#[cfg(any(
    feature = "backup-s3",
    feature = "backup-azure",
    feature = "backup-gcs"
))]
pub use blob::BlobStorage;
pub use local::{LocalStorage, run_local};

use crate::enterprise_deployment::{Backup, BackupConfig};
use crate::{LodError, LodResult, Triple};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::hash::sha256;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// The format of the manifests that are written and read.
pub const FORMAT: &str = "legalis-lod-backup/v1";

/// Most incremental backups after a full one.
const MAX_CHAIN: usize = 32;
const MAX_MANIFEST_BYTES: u64 = 64 << 10;
/// Most bytes of the data of one backup before compression, by default.
const MAX_DATA_BYTES: u64 = 1 << 30;

/// The answer of a storage, when it is there.
pub type StorageFuture<'a, T> = Pin<Box<dyn Future<Output = LodResult<T>> + Send + 'a>>;

/// Where backups are kept: files with names like
/// `production/2026-01.json`.
pub trait BackupStorage: Send + Sync + std::fmt::Debug {
    /// Writes a new file as a whole. Returns `false`, and changes nothing,
    /// when there is one of this name.
    fn put_new<'a>(&'a self, name: &'a str, bytes: Vec<u8>) -> StorageFuture<'a, bool>;

    /// Reads a file of at most `limit` bytes; `None` when there is none.
    fn get<'a>(&'a self, name: &'a str, limit: u64) -> StorageFuture<'a, Option<Vec<u8>>>;

    /// The names of all files that begin with `prefix`, which ends in `/`.
    fn list<'a>(&'a self, prefix: &'a str) -> StorageFuture<'a, Vec<String>>;

    /// Deletes a file; one that is not there is no error.
    fn delete<'a>(&'a self, name: &'a str) -> StorageFuture<'a, ()>;
}

/// The backup that an incremental one adds to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct BaseBackup {
    /// Its name.
    pub id: String,
    /// The digest of its manifest.
    pub manifest_sha256: String,
}

/// What a backup consists of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct BackupManifest {
    /// [`FORMAT`].
    pub format: String,
    /// The name of the backup.
    pub id: String,
    /// The graph it is one of.
    pub deployment_id: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// Counts the backups of a graph.
    pub sequence: u64,
    /// The backup it adds to; `None` for a full one.
    pub base: Option<BaseBackup>,
    /// How many triples the restored graph has.
    pub triple_count: u64,
    /// The digest of the restored graph.
    pub graph_sha256: String,
    /// The name of the file with the data.
    pub data_file: String,
    /// Whether the data is compressed with Zstandard.
    pub compressed: bool,
    /// The size of the data as stored.
    pub stored_bytes: u64,
    /// The digest of the data as stored.
    pub stored_sha256: String,
    /// The size of the data before compression.
    pub plain_bytes: u64,
}

/// A backup that was made.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CreatedBackup {
    /// The record of it.
    pub backup: Backup,
    /// The manifest as it was written.
    pub manifest: BackupManifest,
    /// The digest of the manifest. Keep it elsewhere to notice a forgery.
    pub manifest_sha256: String,
    /// Why the backup is a full one although the latest one should have
    /// been added to: that one could not be restored.
    pub damage: Option<String>,
}

/// The backups of a graph.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct BackupList {
    /// Those with a readable manifest, the oldest first.
    pub backups: Vec<BackupManifest>,
    /// The names of files that should be manifests and are none.
    pub unreadable: Vec<String>,
}

/// The first line of the data: which triples of the base are gone, as
/// places and lengths. The added triples follow, one in a line.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    removed: Vec<(usize, usize)>,
}

/// Makes, restores and removes backups.
#[derive(Debug, Clone)]
pub struct BackupManager {
    storage: Arc<dyn BackupStorage>,
    config: BackupConfig,
    clock: Arc<dyn Clock>,
    max_data_bytes: u64,
}

fn broken(what: impl std::fmt::Display) -> LodError {
    LodError::SerializationError(format!("backup: {what}"))
}

/// Names become file names on every system: letters, digits, `-`, `_` and
/// dots inside.
fn check_name(name: &str) -> LodResult<()> {
    let fits = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    if name.is_empty()
        || name.len() > 100
        || !name.bytes().all(fits)
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
    {
        return Err(broken(format!("{name:?} cannot be the name of a file")));
    }
    Ok(())
}

fn manifest_name(deployment: &str, id: &str) -> String {
    format!("{deployment}/{id}.json")
}

fn parse_manifest(deployment: &str, id: &str, bytes: &[u8]) -> LodResult<BackupManifest> {
    let manifest: BackupManifest = serde_json::from_slice(bytes).map_err(broken)?;
    if manifest.format != FORMAT {
        return Err(LodError::unsupported(format!(
            "the backup format {:?}",
            manifest.format
        )));
    }
    if manifest.id != id
        || manifest.deployment_id != deployment
        || !manifest
            .data_file
            .starts_with(&format!("{deployment}/{id}."))
        || manifest.data_file[deployment.len() + 1..].contains(['/', '\\'])
    {
        return Err(broken(format!(
            "the manifest of {id:?} is that of another backup"
        )));
    }
    Ok(manifest)
}

fn lines(triples: &[Triple]) -> LodResult<Vec<u8>> {
    let mut bytes = Vec::new();
    for triple in triples {
        serde_json::to_writer(&mut bytes, triple).map_err(broken)?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}

fn graph_digest(triples: &[Triple]) -> LodResult<String> {
    Ok(sha256(&lines(triples)?).to_hex())
}

/// The data that turns `old` into `new`: a store appends what is new and
/// keeps the order of the rest.
fn difference(old: &[Triple], new: &[Triple]) -> LodResult<Vec<u8>> {
    let mut removed: Vec<(usize, usize)> = Vec::new();
    let mut kept = 0;
    for (place, triple) in old.iter().enumerate() {
        if new.get(kept) == Some(triple) {
            kept += 1;
            continue;
        }
        match removed.last_mut() {
            Some((start, length)) if *start + *length == place => *length += 1,
            _ => removed.push((place, 1)),
        }
    }
    let mut bytes = serde_json::to_vec(&Header { removed }).map_err(broken)?;
    bytes.push(b'\n');
    bytes.extend(lines(new.get(kept..).unwrap_or_default())?);
    Ok(bytes)
}

fn apply(state: Vec<Triple>, data: &[u8]) -> LodResult<Vec<Triple>> {
    let text = std::str::from_utf8(data).map_err(broken)?;
    let mut lines = text.lines();
    let header: Header = serde_json::from_str(lines.next().unwrap_or_default()).map_err(broken)?;
    let mut result = Vec::with_capacity(state.len());
    let mut removed = header.removed.into_iter().peekable();
    let mut gone = 0..0;
    let count = state.len();
    for (place, triple) in state.into_iter().enumerate() {
        if let Some((start, length)) = removed.next_if(|(start, _)| *start == place) {
            let end = start
                .checked_add(length)
                .filter(|end| *end <= count && place >= gone.end)
                .ok_or_else(|| broken("the removed triples are not in the base"))?;
            gone = start..end;
        }
        if !gone.contains(&place) {
            result.push(triple);
        }
    }
    if removed.next().is_some() {
        return Err(broken("the removed triples are not in the base"));
    }
    for line in lines {
        result.push(serde_json::from_str(line).map_err(broken)?);
    }
    Ok(result)
}

impl BackupManager {
    /// Backups in the directory [`BackupConfig::storage_location`]. It is
    /// made when the first backup is.
    ///
    /// # Errors
    ///
    /// [`LodError::is_not_configured`] when the location is empty or a URL,
    /// for which [`Self::with_storage`] is needed.
    pub fn local(config: BackupConfig) -> LodResult<Self> {
        let location = config.storage_location.as_str();
        if location.is_empty() || location.contains("://") {
            return Err(LodError::not_configured(format!(
                "a directory for backups ({location:?} is none)"
            )));
        }
        let storage = LocalStorage::new(location);
        Ok(Self::with_storage(config, Arc::new(storage)))
    }

    /// Backups in any storage. [`BackupConfig::storage_location`] is then
    /// only written into the records.
    #[must_use]
    pub fn with_storage(config: BackupConfig, storage: Arc<dyn BackupStorage>) -> Self {
        Self {
            storage,
            config,
            clock: Arc::new(SystemClock),
            max_data_bytes: MAX_DATA_BYTES,
        }
    }

    /// Takes the time from another clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The most bytes that the data of one backup may have before
    /// compression (1 GiB by default).
    #[must_use]
    pub fn with_max_data_bytes(mut self, bytes: u64) -> Self {
        self.max_data_bytes = bytes;
        self
    }

    async fn manifest(&self, deployment: &str, id: &str) -> LodResult<(BackupManifest, String)> {
        check_name(deployment)?;
        check_name(id)?;
        self.read(deployment, id).await?
    }

    /// Reads a manifest and its digest. The outer error is one of the
    /// storage, the inner one of the manifest.
    async fn read(
        &self,
        deployment: &str,
        id: &str,
    ) -> LodResult<LodResult<(BackupManifest, String)>> {
        let name = manifest_name(deployment, id);
        let Some(bytes) = self.storage.get(&name, MAX_MANIFEST_BYTES).await? else {
            return Ok(Err(broken(format!("there is no {name}"))));
        };
        Ok(parse_manifest(deployment, id, &bytes).map(|m| (m, sha256(&bytes).to_hex())))
    }

    /// The backups of a graph.
    ///
    /// # Errors
    ///
    /// When the storage cannot be read. A manifest that is damaged is
    /// listed as unreadable.
    pub async fn list(&self, deployment: &str) -> LodResult<BackupList> {
        check_name(deployment)?;
        let prefix = format!("{deployment}/");
        let mut list = BackupList::default();
        for name in self.storage.list(&prefix).await? {
            let Some(id) = name
                .strip_prefix(&prefix)
                .and_then(|file| file.strip_suffix(".json"))
            else {
                continue;
            };
            if check_name(id).is_err() {
                list.unreadable.push(name);
                continue;
            }
            match self.read(deployment, id).await? {
                Ok((manifest, _)) => list.backups.push(manifest),
                Err(_) => list.unreadable.push(name),
            }
        }
        list.backups.sort_by(|a, b| {
            (a.sequence, a.created_at, &a.id).cmp(&(b.sequence, b.created_at, &b.id))
        });
        Ok(list)
    }

    /// Backs up a graph under a new name.
    ///
    /// # Errors
    ///
    /// When a name cannot be a file name, there is a backup of this name,
    /// the data is larger than the limit, or the storage fails. A backup
    /// without a manifest does not exist, so a failure leaves none.
    pub async fn create(
        &self,
        deployment: &str,
        id: &str,
        triples: &[Triple],
    ) -> LodResult<CreatedBackup> {
        check_name(id)?;
        let list = self.list(deployment).await?;
        let latest = list.backups.last();
        let mut damage = None;
        let mut base = None;
        if self.config.incremental
            && let Some(latest) = latest
        {
            match self.chain(deployment, &latest.id, None).await {
                Ok(chain) if chain.len() > MAX_CHAIN => {}
                Ok(chain) => {
                    let digest = chain.first().map(|(_, digest)| digest.clone());
                    match self.replay(chain).await {
                        Ok(state) => base = digest.map(|digest| (latest.id.clone(), digest, state)),
                        Err(error) => damage = Some(error.to_string()),
                    }
                }
                Err(error) => damage = Some(error.to_string()),
            }
        }
        let old = base.as_ref().map_or(&[][..], |(_, _, state)| state);
        let plain = difference(old, triples)?;
        let plain_bytes = plain.len() as u64;
        if plain_bytes > self.max_data_bytes {
            return Err(broken(format!(
                "{plain_bytes} bytes are more than the limit of {}",
                self.max_data_bytes
            )));
        }
        let data = if self.config.compress {
            oxiarc_zstd::compress_with_level(&plain, 3).map_err(broken)?
        } else {
            plain
        };
        let stored_sha256 = sha256(&data).to_hex();
        // The digest in the name lets another attempt follow a failed one.
        let data_file = format!("{deployment}/{id}.{stored_sha256}.data");
        let manifest = BackupManifest {
            format: FORMAT.to_string(),
            id: id.to_string(),
            deployment_id: deployment.to_string(),
            created_at: self.clock.now(),
            sequence: latest.map_or(0, |latest| latest.sequence.saturating_add(1)),
            base: base.map(|(id, manifest_sha256, _)| BaseBackup {
                id,
                manifest_sha256,
            }),
            triple_count: triples.len() as u64,
            graph_sha256: graph_digest(triples)?,
            data_file,
            compressed: self.config.compress,
            stored_bytes: data.len() as u64,
            stored_sha256,
            plain_bytes,
        };
        if !self
            .storage
            .put_new(&manifest.data_file, data.clone())
            .await?
        {
            let known = self
                .storage
                .get(&manifest.data_file, manifest.stored_bytes)
                .await?;
            if known.as_ref() != Some(&data) {
                return Err(broken(format!("{} is damaged", manifest.data_file)));
            }
        }
        let bytes = serde_json::to_vec_pretty(&manifest).map_err(broken)?;
        let name = manifest_name(deployment, id);
        let manifest_sha256 = sha256(&bytes).to_hex();
        if !self.storage.put_new(&name, bytes).await? {
            return Err(broken(format!("there is a backup {id:?} already")));
        }
        Ok(CreatedBackup {
            backup: self.record(&manifest),
            manifest,
            manifest_sha256,
            damage,
        })
    }

    /// The record of a backup, with its size as stored.
    fn record(&self, manifest: &BackupManifest) -> Backup {
        let count = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
        Backup {
            id: manifest.id.clone(),
            deployment_id: manifest.deployment_id.clone(),
            created_at: manifest.created_at,
            size_mb: count(manifest.stored_bytes.div_ceil(1 << 20)),
            triple_count: count(manifest.triple_count),
            incremental: manifest.base.is_some(),
            storage_path: format!(
                "{}/{}",
                self.config.storage_location.trim_end_matches('/'),
                manifest_name(&manifest.deployment_id, &manifest.id)
            ),
        }
    }

    /// The manifests that a backup needs with their digests, itself first
    /// and the full one last.
    async fn chain(
        &self,
        deployment: &str,
        id: &str,
        pinned: Option<&str>,
    ) -> LodResult<Vec<(BackupManifest, String)>> {
        let mut chain: Vec<(BackupManifest, String)> = Vec::new();
        let mut next = Some((id.to_string(), pinned.map(str::to_ascii_lowercase)));
        while let Some((id, expected)) = next {
            if chain.len() > MAX_CHAIN {
                return Err(broken("too many backups add to each other"));
            }
            let (manifest, digest) = self.manifest(deployment, &id).await?;
            if expected.is_some_and(|expected| expected != digest) {
                return Err(broken(format!("the manifest of {id:?} was changed")));
            }
            next = manifest
                .base
                .as_ref()
                .map(|base| (base.id.clone(), Some(base.manifest_sha256.clone())));
            chain.push((manifest, digest));
        }
        Ok(chain)
    }

    async fn replay(&self, chain: Vec<(BackupManifest, String)>) -> LodResult<Vec<Triple>> {
        let mut state = Vec::new();
        for (manifest, _) in chain.into_iter().rev() {
            let name = &manifest.data_file;
            let limit = manifest.stored_bytes.min(self.max_data_bytes);
            let data = self
                .storage
                .get(name, limit)
                .await?
                .ok_or_else(|| broken(format!("there is no {name}")))?;
            if data.len() as u64 != manifest.stored_bytes
                || sha256(&data).to_hex() != manifest.stored_sha256
            {
                return Err(broken(format!("{name} is damaged")));
            }
            let plain = if manifest.compressed {
                let limit = manifest.plain_bytes.min(self.max_data_bytes);
                let limit = usize::try_from(limit).map_err(broken)?;
                oxiarc_zstd::decompress_multi_frame_with_limit(&data, limit).map_err(broken)?
            } else {
                data
            };
            state = apply(state, &plain)?;
            if state.len() as u64 != manifest.triple_count
                || graph_digest(&state)? != manifest.graph_sha256
            {
                return Err(broken(format!(
                    "{name} does not give the graph that was backed up"
                )));
            }
        }
        Ok(state)
    }

    /// The graph as it was backed up. With the digest of the manifest that
    /// [`Self::create`] returned, a manifest that was replaced is refused.
    ///
    /// # Errors
    ///
    /// When the backup, or one it adds to, is missing, damaged, changed or
    /// larger than the limit.
    pub async fn restore(
        &self,
        deployment: &str,
        id: &str,
        manifest_sha256: Option<&str>,
    ) -> LodResult<Vec<Triple>> {
        let chain = self.chain(deployment, id, manifest_sha256).await?;
        self.replay(chain).await
    }

    /// Deletes the backups that are older than
    /// [`BackupConfig::retention_days`], and returns their names. The latest
    /// one stays, and so do those that a younger one adds to.
    ///
    /// # Errors
    ///
    /// When the storage fails, and when a manifest is unreadable: it may
    /// need one of the others. Nothing is deleted then.
    pub async fn prune(&self, deployment: &str) -> LodResult<Vec<String>> {
        let list = self.list(deployment).await?;
        if !list.unreadable.is_empty() {
            return Err(broken(format!(
                "nothing was deleted, as these are damaged: {}",
                list.unreadable.join(", ")
            )));
        }
        let days = i64::try_from(self.config.retention_days).unwrap_or(i64::MAX);
        let Some(oldest) = chrono::Duration::try_days(days)
            .and_then(|kept| self.clock.now().checked_sub_signed(kept))
        else {
            return Ok(Vec::new());
        };
        let by_id: HashMap<&str, &BackupManifest> =
            list.backups.iter().map(|m| (m.id.as_str(), m)).collect();
        let latest = list.backups.last().map(|m| m.id.as_str());
        let mut needed: HashSet<&str> = HashSet::new();
        for manifest in &list.backups {
            if manifest.created_at < oldest && Some(manifest.id.as_str()) != latest {
                continue;
            }
            let mut next = Some(manifest);
            while let Some(one) = next
                && needed.insert(&one.id)
            {
                next = one
                    .base
                    .as_ref()
                    .and_then(|base| by_id.get(base.id.as_str()).copied());
            }
        }
        let mut deleted = Vec::new();
        // The younger one first, so that none ever lacks its base.
        for manifest in list.backups.iter().rev() {
            if needed.contains(manifest.id.as_str()) {
                continue;
            }
            self.storage
                .delete(&manifest_name(deployment, &manifest.id))
                .await?;
            self.storage.delete(&manifest.data_file).await?;
            deleted.push(manifest.id.clone());
        }
        Ok(deleted)
    }
}
