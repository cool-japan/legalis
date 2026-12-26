//! The conversion cache, in memory and on disk.

use crate::{ConversionReport, InteropError, InteropResult, LegalFormat};
use legalis_core::Statute;
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::digest::statute_digest;
use legalis_crypto::hash::sha256;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// First line of an entry file, before the digest of the rest.
const MAGIC: &str = "legalis-conversion 1 ";
/// End of the name of an entry file.
const SUFFIX: &str = ".conversion";
/// Start of the name of a file that is still being written.
const TEMPORARY: &str = ".legalis-tmp-";
/// Largest entry that is written to disk or read from it.
const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;

/// Conversion cache that keeps the most recently used results, in memory
/// ([`Self::new`]) or also on disk ([`Self::with_disk_cache`]).
///
/// An entry is found by the SHA-256 digest of the format, the full source
/// text and the version of this crate; a newer version, whose importers may
/// read the source differently, does not use the entries of an older one.
/// When the cache is full, the entry that was not used for the longest time
/// goes.
///
/// # On disk
///
/// Every entry is one file, written under another name and renamed when it
/// is complete. A file whose content does not match its digest is not used.
/// The digest finds damage, not forgery: whoever can write to the directory
/// can write an entry with a correct digest, so the directory has to belong
/// to the user of the cache. Entries contain the statutes in plain text.
/// Several caches, also of several processes, can use one directory; each
/// applies its own limit to the entries it knows of.
#[derive(Clone)]
pub struct PersistentCache {
    state: Arc<Mutex<State>>,
    directory: Option<PathBuf>,
    pub(super) max_entries: usize,
    clock: Arc<dyn Clock>,
}

#[derive(Default)]
struct State {
    entries: HashMap<String, Slot>,
    /// The next value of [`Slot::used`].
    next: u64,
}

struct Slot {
    /// Position in the order of use. It is a part of the file name, so the
    /// order is kept with the files.
    used: u64,
    /// `None` until the file is read.
    held: Option<CachedConversion>,
}

/// A cached conversion result.
#[derive(Clone, Debug)]
pub struct CachedConversion {
    /// Cached statutes
    pub statutes: Vec<Statute>,
    /// Cached report
    pub report: ConversionReport,
    /// Timestamp of cache entry
    pub timestamp: u64,
    /// The first 64 bits of the digest that identifies the entry, for
    /// information; entries are found by the full digest
    pub source_hash: u64,
}

/// The content of an entry file, after its first line.
#[derive(Serialize, Deserialize)]
struct Stored {
    key: String,
    timestamp: u64,
    statutes: Vec<Statute>,
    report: ConversionReport,
}

fn damaged(path: &Path, why: impl std::fmt::Display) -> InteropError {
    InteropError::ValidationError(format!("cache entry {} is damaged: {why}", path.display()))
}

fn key_of(source: &str, format: LegalFormat) -> (String, u64) {
    // No NUL in the parts before the source, so the parts cannot be read
    // in two ways.
    let version = env!("CARGO_PKG_VERSION");
    let text = format!("legalis-interop conversion cache/1\0{version}\0{format:?}\0{source}");
    let digest = sha256(text.as_bytes());
    let bytes: &[u8] = digest.as_ref();
    let start = bytes.iter().take(8).fold(0, |n, b| n << 8 | u64::from(*b));
    (digest.to_hex(), start)
}

fn file_name(key: &str, used: u64) -> String {
    format!("{key}-{used:016x}{SUFFIX}")
}

/// The key and position in the name of an entry file.
fn parse_name(name: &str) -> Option<(&str, u64)> {
    let (key, used) = name.strip_suffix(SUFFIX)?.split_once('-')?;
    let hex = |text: &str| {
        text.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if key.len() != 64 || used.len() != 16 || !hex(key) || !hex(used) {
        return None;
    }
    Some((key, u64::from_str_radix(used, 16).ok()?))
}

impl PersistentCache {
    /// Creates a cache in memory. One with room for 0 entries stores
    /// nothing.
    pub fn new(max_entries: usize) -> Self {
        Self {
            state: Arc::default(),
            directory: None,
            max_entries,
            clock: Arc::new(SystemClock),
        }
    }

    /// The clock for the time stamps of new entries.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Creates a cache that keeps its entries in `cache_dir`, which is
    /// created if it does not exist, and has those that are there already.
    ///
    /// # Errors
    ///
    /// [`InteropError::IoError`] when the directory cannot be created or
    /// read.
    pub fn with_disk_cache(max_entries: usize, cache_dir: impl AsRef<Path>) -> InteropResult<Self> {
        let directory = cache_dir.as_ref().to_path_buf();
        fs::create_dir_all(&directory)?;
        let mut state = State::default();
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with(TEMPORARY) {
                // Left by a process that did not finish.
                let age = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(|t| t.elapsed());
                if matches!(age, Ok(Ok(age)) if age > Duration::from_secs(3600)) {
                    remove(&entry.path());
                }
            } else if let Some((key, used)) = parse_name(name) {
                state.next = state.next.max(used.saturating_add(1));
                let slot = Slot { used, held: None };
                // The same entry of two caches: the older file goes.
                if let Some(other) = state.entries.insert(key.to_string(), slot) {
                    let older = other.used.min(used);
                    remove(&directory.join(file_name(key, older)));
                    let slot = Slot {
                        used: other.used.max(used),
                        held: None,
                    };
                    state.entries.insert(key.to_string(), slot);
                }
            }
        }
        let cache = Self {
            state: Arc::new(Mutex::new(state)),
            directory: Some(directory),
            max_entries,
            clock: Arc::new(SystemClock),
        };
        if let Ok(mut state) = cache.state.lock() {
            cache.evict(&mut state);
        }
        Ok(cache)
    }

    /// Gets a cached conversion if available. A damaged entry counts as not
    /// available; [`Self::try_get`] reports it.
    pub fn get(
        &self,
        source: &str,
        format: LegalFormat,
    ) -> Option<(Vec<Statute>, ConversionReport)> {
        self.try_get(source, format).ok().flatten()
    }

    /// Gets a cached conversion if available.
    ///
    /// # Errors
    ///
    /// [`InteropError::ValidationError`] when the file of the entry is
    /// damaged; it is removed. [`InteropError::IoError`] when the directory
    /// or the file cannot be read.
    pub fn try_get(
        &self,
        source: &str,
        format: LegalFormat,
    ) -> InteropResult<Option<(Vec<Statute>, ConversionReport)>> {
        let (key, _) = key_of(source, format);
        let mut state = self.lock()?;
        if let Some(held) = state.entries.get(&key).and_then(|slot| slot.held.clone()) {
            self.touch(&mut state, &key, held.clone());
            return Ok(Some((held.statutes, held.report)));
        }
        let Some(directory) = &self.directory else {
            return Ok(None);
        };
        // Another cache may have renamed, replaced or removed the file.
        let Some((path, used)) = Self::newest_file(directory, &key)? else {
            state.entries.remove(&key);
            return Ok(None);
        };
        match Self::read(&path, &key) {
            Ok(found) => {
                state.next = state.next.max(used.saturating_add(1));
                state.entries.insert(key.clone(), Slot { used, held: None });
                self.touch(&mut state, &key, found.clone());
                self.evict(&mut state);
                Ok(Some((found.statutes, found.report)))
            }
            Err(InteropError::IoError(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => {
                if matches!(error, InteropError::ValidationError(_)) {
                    remove(&path);
                    state.entries.remove(&key);
                }
                Err(error)
            }
        }
    }

    /// Stores a conversion in the cache. When it cannot be written to disk
    /// it is kept in memory only; [`Self::try_put`] reports that.
    pub fn put(
        &self,
        source: &str,
        format: LegalFormat,
        statutes: Vec<Statute>,
        report: ConversionReport,
    ) {
        // The entry is in memory, and a cache may forget: see above.
        let _ = self.try_put(source, format, statutes, report);
    }

    /// Stores a conversion in the cache. When this returns `Ok`, a cache
    /// with a directory has written it there.
    ///
    /// # Errors
    ///
    /// [`InteropError::IoError`] when the file cannot be written and
    /// [`InteropError::SerializationError`] when a statute cannot be written
    /// without a loss (a threshold that is not a number). The entry is then
    /// in memory only.
    pub fn try_put(
        &self,
        source: &str,
        format: LegalFormat,
        statutes: Vec<Statute>,
        report: ConversionReport,
    ) -> InteropResult<()> {
        if self.max_entries == 0 {
            return Ok(());
        }
        let (key, source_hash) = key_of(source, format);
        let entry = CachedConversion {
            statutes,
            report,
            timestamp: u64::try_from(self.clock.now().timestamp()).unwrap_or_default(),
            source_hash,
        };
        let text = self.directory.as_ref().map(|_| Self::render(&key, &entry));
        let mut state = self.lock()?;
        let used = state.next;
        state.next = used.saturating_add(1);
        let slot = Slot {
            used,
            held: Some(entry),
        };
        let before = state.entries.insert(key.clone(), slot);
        self.evict(&mut state);
        let (Some(directory), Some(text)) = (&self.directory, text) else {
            return Ok(());
        };
        let written = text.and_then(|text| write(directory, &file_name(&key, used), &text));
        if let Some(before) = before {
            remove(&directory.join(file_name(&key, before.used)));
        }
        written
    }

    /// Clears the cache, with its files. Files that are not entries stay.
    pub fn clear(&self) {
        let Ok(mut state) = self.lock() else { return };
        state.entries.clear();
        let Some(directory) = &self.directory else {
            return;
        };
        for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
            if entry.file_name().to_str().and_then(parse_name).is_some() {
                remove(&entry.path());
            }
        }
    }

    /// Returns the number of cached entries.
    pub fn size(&self) -> usize {
        self.lock().map(|state| state.entries.len()).unwrap_or(0)
    }

    fn lock(&self) -> InteropResult<std::sync::MutexGuard<'_, State>> {
        self.state.lock().map_err(|_| {
            InteropError::IoError(std::io::Error::other(
                "a thread panicked while it used the conversion cache",
            ))
        })
    }

    /// Makes `key` the most recently used entry.
    fn touch(&self, state: &mut State, key: &str, held: CachedConversion) {
        let used = state.next;
        state.next = used.saturating_add(1);
        let slot = Slot {
            used,
            held: Some(held),
        };
        let before = state.entries.insert(key.to_string(), slot);
        if let (Some(directory), Some(before)) = (&self.directory, before) {
            // When this fails the entry only looks older than it is.
            let _ = fs::rename(
                directory.join(file_name(key, before.used)),
                directory.join(file_name(key, used)),
            );
        }
    }

    fn evict(&self, state: &mut State) {
        while state.entries.len() > self.max_entries {
            let oldest = state.entries.iter().min_by_key(|(_, slot)| slot.used);
            let Some((key, used)) = oldest.map(|(key, slot)| (key.clone(), slot.used)) else {
                return;
            };
            state.entries.remove(&key);
            if let Some(directory) = &self.directory {
                remove(&directory.join(file_name(&key, used)));
            }
        }
    }

    fn newest_file(directory: &Path, key: &str) -> InteropResult<Option<(PathBuf, u64)>> {
        let mut newest: Option<(PathBuf, u64)> = None;
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some((found, used)) = name.to_str().and_then(parse_name)
                && found == key
                && newest.as_ref().is_none_or(|(_, n)| used > *n)
            {
                newest = Some((entry.path(), used));
            }
        }
        Ok(newest)
    }

    fn render(key: &str, entry: &CachedConversion) -> InteropResult<String> {
        let failed = |e: &dyn std::fmt::Display| {
            InteropError::SerializationError(format!("the conversion cannot be stored: {e}"))
        };
        let json = serde_json::to_string(&Stored {
            key: key.to_string(),
            timestamp: entry.timestamp,
            statutes: entry.statutes.clone(),
            report: entry.report.clone(),
        })
        .map_err(|e| failed(&e))?;
        // What is read later has to be what was given.
        let back: Stored = serde_json::from_str(&json).map_err(|e| failed(&e))?;
        for (one, other) in entry.statutes.iter().zip(&back.statutes) {
            let one = statute_digest(one).map_err(|e| failed(&e))?;
            if one != statute_digest(other).map_err(|e| failed(&e))? {
                return Err(failed(&"a statute changes when it is written as JSON"));
            }
        }
        Ok(format!(
            "{MAGIC}{}\n{json}",
            sha256(json.as_bytes()).to_hex()
        ))
    }

    fn read(path: &Path, key: &str) -> InteropResult<CachedConversion> {
        let size = fs::metadata(path)?.len();
        if size > MAX_ENTRY_BYTES {
            return Err(damaged(path, format!("{size} bytes")));
        }
        let text = String::from_utf8(fs::read(path)?).map_err(|e| damaged(path, e))?;
        let (first, json) = text
            .split_once('\n')
            .ok_or_else(|| damaged(path, "it is cut off"))?;
        let digest = first
            .strip_prefix(MAGIC)
            .ok_or_else(|| damaged(path, "it does not start like an entry"))?;
        if sha256(json.as_bytes()).to_hex() != digest {
            return Err(damaged(path, "its digest does not match"));
        }
        let stored: Stored = serde_json::from_str(json).map_err(|e| damaged(path, e))?;
        if stored.key != key {
            return Err(damaged(path, "it is the entry of another source"));
        }
        let start = key.get(..16).unwrap_or_default();
        Ok(CachedConversion {
            statutes: stored.statutes,
            report: stored.report,
            timestamp: stored.timestamp,
            source_hash: u64::from_str_radix(start, 16).unwrap_or_default(),
        })
    }
}

/// Removes a file of the cache. One that cannot be removed is found again
/// when the directory is opened the next time.
fn remove(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Writes a file so that it is there in full or not at all.
fn write(directory: &Path, name: &str, text: &str) -> InteropResult<()> {
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    if text.len() as u64 > MAX_ENTRY_BYTES {
        return Err(InteropError::SerializationError(format!(
            "the conversion has {} bytes; at most {MAX_ENTRY_BYTES} are stored on disk",
            text.len()
        )));
    }
    let n = WRITTEN.fetch_add(1, Ordering::Relaxed);
    let temporary = directory.join(format!("{TEMPORARY}{}-{n}", std::process::id()));
    let done = fs::write(&temporary, text)
        .and_then(|()| fs::rename(&temporary, directory.join(name)))
        .map_err(InteropError::IoError);
    if done.is_err() {
        remove(&temporary);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn statute(value: f64) -> Statute {
        Statute::new("a", "A", Effect::new(EffectType::Grant, "x")).with_precondition(
            Condition::Threshold {
                attributes: vec![("k".into(), 0.1)],
                operator: ComparisonOp::LessThan,
                value,
            },
        )
    }

    fn put(cache: &PersistentCache, source: &str) -> InteropResult<()> {
        let mut report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
        report.add_warning(source);
        cache.try_put(source, LegalFormat::L4, vec![statute(0.1 + 0.2)], report)
    }

    fn files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
        let mut paths: Vec<PathBuf> = fs::read_dir(dir)?
            .map(|e| e.map(|e| e.path()))
            .collect::<Result<_, _>>()?;
        paths.sort();
        Ok(paths)
    }

    fn has(cache: &PersistentCache, source: &str) -> bool {
        cache.get(source, LegalFormat::L4).is_some()
    }

    #[test]
    fn entries_and_their_order_survive_a_restart() -> TestResult {
        let dir = tempfile::tempdir()?;
        let first = PersistentCache::with_disk_cache(3, dir.path())?;
        for source in ["a", "b", "c"] {
            put(&first, source)?;
        }
        assert!(has(&first, "a"));
        drop(first);

        let second = PersistentCache::with_disk_cache(3, dir.path())?;
        assert_eq!(second.size(), 3);
        put(&second, "d")?;
        assert_eq!(files(dir.path())?.len(), 3);
        assert!(!has(&second, "b"), "b was used least recently");
        let (statutes, report) = second.get("a", LegalFormat::L4).ok_or("a")?;
        assert_eq!(statutes[0].preconditions, statute(0.1 + 0.2).preconditions);
        assert_eq!(report.warnings, ["a"]);
        assert!(
            second.get("a", LegalFormat::Catala).is_none(),
            "another format"
        );
        // A smaller cache keeps the newest.
        let small = PersistentCache::with_disk_cache(1, dir.path())?;
        assert_eq!((small.size(), has(&small, "a")), (1, true));
        assert_eq!(files(dir.path())?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_changed_file_is_not_used() -> TestResult {
        let dir = tempfile::tempdir()?;
        let changes: [fn(&str) -> String; 4] = [
            |text| text.replace("0.30000000000000004", "0.4"),
            |text| text.chars().take(text.len() / 2).collect(),
            |_| String::new(),
            |text| text.replacen("legalis-conversion 1", "legalis-conversion 2", 1),
        ];
        for change in changes {
            put(&PersistentCache::with_disk_cache(3, dir.path())?, "a")?;
            let path = files(dir.path())?.pop().ok_or("no file")?;
            let text = fs::read_to_string(&path)?;
            let changed = change(&text);
            assert_ne!(changed, text);
            fs::write(&path, changed)?;
            let cache = PersistentCache::with_disk_cache(3, dir.path())?;
            let answer = cache.try_get("a", LegalFormat::L4);
            assert!(
                matches!(answer, Err(InteropError::ValidationError(_))),
                "{answer:?}"
            );
            assert!(!path.exists());
            assert!(!has(&cache, "a"));
        }
        // An entry under the name of another one.
        let cache = PersistentCache::with_disk_cache(3, dir.path())?;
        put(&cache, "a")?;
        let path = files(dir.path())?.pop().ok_or("no file")?;
        let (other, _) = key_of("b", LegalFormat::L4);
        fs::rename(path, dir.path().join(file_name(&other, 9)))?;
        assert!(cache.try_get("b", LegalFormat::L4).is_err());
        Ok(())
    }

    #[test]
    fn two_caches_share_a_directory() -> TestResult {
        let dir = tempfile::tempdir()?;
        let one = PersistentCache::with_disk_cache(5, dir.path())?;
        let two = PersistentCache::with_disk_cache(5, dir.path())?;
        put(&one, "a")?;
        assert!(has(&two, "a"), "written after the second was opened");
        put(&two, "a")?;
        assert!(has(&PersistentCache::with_disk_cache(5, dir.path())?, "a"));
        Ok(())
    }

    #[test]
    fn clear_removes_the_entries_and_nothing_else() -> TestResult {
        let dir = tempfile::tempdir()?;
        let other = dir.path().join("notes.txt");
        fs::write(&other, "mine")?;
        let cache = PersistentCache::with_disk_cache(5, dir.path())?;
        put(&cache, "a")?;
        cache.clear();
        assert_eq!(cache.size(), 0);
        assert_eq!(files(dir.path())?, [other]);
        Ok(())
    }

    #[test]
    fn a_failure_to_write_is_reported() -> TestResult {
        let dir = tempfile::tempdir()?;
        let cache = PersistentCache::with_disk_cache(5, dir.path().join("cache"))?;
        let report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
        let not_a_number = vec![statute(f64::NAN)];
        let answer = cache.try_put("n", LegalFormat::L4, not_a_number, report);
        assert!(
            matches!(answer, Err(InteropError::SerializationError(_))),
            "{answer:?}"
        );
        fs::remove_dir_all(dir.path().join("cache"))?;
        assert!(matches!(put(&cache, "a"), Err(InteropError::IoError(_))));
        assert!(has(&cache, "a"), "it is kept in memory");
        assert!(put(&PersistentCache::new(0), "a").is_ok());
        Ok(())
    }

    #[test]
    fn the_cache_can_cross_a_panic_boundary() {
        fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
        check::<PersistentCache>();
        check::<super::super::HighPerformanceConverter>();
    }
}
