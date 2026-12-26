//! Performance enhancements for legal document conversion.
//!
//! This module provides:
//! - Import of a large document a few records at a time ([`LazyImport`])
//! - Reading of large files in parts ([`BufferedFileReader`])
//! - A cache of conversion results, in memory or on disk
//!   ([`PersistentCache`])
//! - A note of the last source, to skip a conversion without changes
//!   ([`IncrementalConverter`])
//! - Parsing on several threads (`ParallelParser`, feature `parallel`)

use crate::{ConversionReport, InteropResult, LegalFormat};
use legalis_core::Statute;

mod cache;
mod file;
mod lazy;

pub use cache::{CachedConversion, PersistentCache};
pub use file::BufferedFileReader;
#[allow(deprecated)]
pub use file::MmapFileReader;
pub use lazy::LazyImport;

/// Hands out a text in chunks of whole lines.
///
/// It knows nothing of the format: a statute that is longer than a line can
/// be in two chunks. [`HighPerformanceConverter::import_lazily`] cuts
/// between the records of a document.
pub struct LazyParser {
    /// Source text split into chunks
    chunks: Vec<String>,
    /// Current parsing position
    position: usize,
}

impl LazyParser {
    /// Creates a new lazy parser with default chunk size (64KB).
    pub fn new(source: &str) -> Self {
        Self::with_chunk_size(source, 65536)
    }

    /// Creates a new lazy parser with custom chunk size.
    pub fn with_chunk_size(source: &str, chunk_size: usize) -> Self {
        let chunks = Self::split_into_chunks(source, chunk_size);
        Self {
            chunks,
            position: 0,
        }
    }

    /// Splits source text between lines. A line longer than the chunk size
    /// is a chunk of its own.
    fn split_into_chunks(source: &str, chunk_size: usize) -> Vec<String> {
        let mut chunks = Vec::new();
        let mut current_chunk = String::new();

        for line in source.lines() {
            if current_chunk.len() + line.len() + 1 > chunk_size && !current_chunk.is_empty() {
                chunks.push(current_chunk.clone());
                current_chunk.clear();
            }
            current_chunk.push_str(line);
            current_chunk.push('\n');
        }

        if !current_chunk.is_empty() {
            chunks.push(current_chunk);
        }

        chunks
    }

    /// Returns the next chunk of text to parse.
    pub fn next_chunk(&mut self) -> Option<&str> {
        if self.position < self.chunks.len() {
            let chunk = &self.chunks[self.position];
            self.position += 1;
            Some(chunk)
        } else {
            None
        }
    }

    /// Resets the parser to the beginning.
    pub fn reset(&mut self) {
        self.position = 0;
    }

    /// Returns the total number of chunks.
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Returns the current parsing progress (0.0 - 1.0).
    pub fn progress(&self) -> f64 {
        if self.chunks.is_empty() {
            1.0
        } else {
            self.position as f64 / self.chunks.len() as f64
        }
    }
}

/// Incremental re-conversion tracker.
pub struct IncrementalConverter {
    /// Previous source text
    previous_source: Option<String>,
    /// Previous statutes
    previous_statutes: Vec<Statute>,
    /// Changed chunks
    changed_chunks: Vec<usize>,
}

impl IncrementalConverter {
    /// Creates a new incremental converter.
    pub fn new() -> Self {
        Self {
            previous_source: None,
            previous_statutes: Vec::new(),
            changed_chunks: Vec::new(),
        }
    }

    /// Whether `source` differs from the text of the previous call; the first
    /// text always does.
    pub fn detect_changes(&mut self, source: &str) -> bool {
        let changed = self.has_changed(source);
        if changed {
            self.previous_source = Some(source.to_string());
        }
        changed
    }

    /// Stores conversion results for future comparisons.
    pub fn store_results(&mut self, statutes: Vec<Statute>) {
        self.previous_statutes = statutes;
        self.changed_chunks.clear();
    }

    /// Returns previously converted statutes.
    pub fn previous_results(&self) -> &[Statute] {
        &self.previous_statutes
    }

    /// Checks if source has changed since last conversion.
    pub fn has_changed(&self, source: &str) -> bool {
        self.previous_source.as_deref() != Some(source)
    }
}

impl Default for IncrementalConverter {
    fn default() -> Self {
        Self::new()
    }
}

/// Parallel parser with work stealing for multi-core utilization.
#[cfg(feature = "parallel")]
pub struct ParallelParser {
    /// Number of worker threads
    num_workers: usize,
    /// Whether the threads are those of the global pool.
    global: bool,
}

#[cfg(feature = "parallel")]
impl ParallelParser {
    /// Creates a new parallel parser on the global thread pool, whose
    /// number of threads rayon chooses.
    pub fn new() -> Self {
        Self {
            num_workers: rayon::current_num_threads(),
            global: true,
        }
    }

    /// Creates a parallel parser with specific thread count. Every call
    /// starts that many threads and ends them; 0 stands for the number that
    /// rayon chooses.
    pub fn with_workers(num_workers: usize) -> Self {
        Self {
            num_workers,
            global: false,
        }
    }

    /// Runs `work` on the threads of this parser.
    fn run<R: Send>(&self, work: impl FnOnce() -> R + Send) -> InteropResult<R> {
        if self.global {
            return Ok(work());
        }
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(self.num_workers)
            .build()
            .map_err(|e| crate::InteropError::IoError(std::io::Error::other(e)))?;
        Ok(pool.install(work))
    }

    /// Parses multiple documents in parallel. The results are in the order
    /// of `sources`; when the threads cannot be started, each is that error.
    pub fn parse_batch<F>(
        &self,
        sources: Vec<String>,
        parser: F,
    ) -> Vec<InteropResult<Vec<Statute>>>
    where
        F: Fn(&str) -> InteropResult<Vec<Statute>> + Send + Sync,
    {
        use rayon::prelude::*;

        let parsed = self.run(|| sources.par_iter().map(|source| parser(source)).collect());
        parsed.unwrap_or_else(|error| {
            let message = error.to_string();
            let failed = |_| Err(crate::InteropError::ConversionError(message.clone()));
            sources.iter().map(failed).collect()
        })
    }

    /// Parses a large document by splitting into chunks and processing in
    /// parallel. The chunks are those of [`LazyParser`]: whole lines, but
    /// not whole statutes. This is for formats with a statute a line; for
    /// others use [`HighPerformanceConverter::import_lazily`].
    ///
    /// # Errors
    ///
    /// The first error of `parser`, in the order of the document.
    pub fn parse_chunked<F>(
        &self,
        source: &str,
        chunk_size: usize,
        parser: F,
    ) -> InteropResult<Vec<Statute>>
    where
        F: Fn(&str) -> InteropResult<Vec<Statute>> + Send + Sync,
    {
        use rayon::prelude::*;

        let chunks = LazyParser::with_chunk_size(source, chunk_size).chunks;
        let results: Vec<InteropResult<Vec<Statute>>> =
            self.run(|| chunks.par_iter().map(|chunk| parser(chunk)).collect())?;

        // Merge results
        let mut all_statutes = Vec::new();
        for result in results {
            all_statutes.extend(result?);
        }
        Ok(all_statutes)
    }
}

#[cfg(feature = "parallel")]
impl Default for ParallelParser {
    fn default() -> Self {
        Self::new()
    }
}

/// An importer with a cache that reads large documents in parts.
///
/// ```
/// use legalis_interop::LegalFormat;
/// use legalis_interop::performance::HighPerformanceConverter;
///
/// let mut converter = HighPerformanceConverter::new();
/// let source = "RULE a WHEN age >= 18 THEN P MAY vote";
/// let (statutes, _) = converter.import(source, LegalFormat::L4)?;
/// assert_eq!(statutes.len(), 1);
/// assert!(converter.get_cached(source, LegalFormat::L4).is_some());
/// # Ok::<(), legalis_interop::InteropError>(())
/// ```
pub struct HighPerformanceConverter {
    /// Persistent cache
    cache: PersistentCache,
    /// Incremental converter
    incremental: IncrementalConverter,
    /// Enable lazy parsing
    lazy_parsing: bool,
    /// Chunk size for lazy parsing
    chunk_size: usize,
}

impl HighPerformanceConverter {
    /// Creates a new high-performance converter.
    pub fn new() -> Self {
        Self {
            cache: PersistentCache::new(1000),
            incremental: IncrementalConverter::new(),
            lazy_parsing: true,
            chunk_size: 65536,
        }
    }

    /// Creates a converter with custom cache size.
    pub fn with_cache_size(cache_size: usize) -> Self {
        Self {
            cache: PersistentCache::new(cache_size),
            incremental: IncrementalConverter::new(),
            lazy_parsing: true,
            chunk_size: 65536,
        }
    }

    /// Uses `cache` in place of the own one, for example one on disk.
    #[must_use]
    pub fn with_cache(mut self, cache: PersistentCache) -> Self {
        self.cache = cache;
        self
    }

    /// Imports `source`, or takes the result from the cache.
    ///
    /// With lazy parsing, a document that is larger than the chunk size is
    /// read in parts, if its format allows it. The result is the same.
    ///
    /// # Errors
    ///
    /// Those of [`LegalConverter::import`](crate::LegalConverter::import).
    pub fn import(
        &mut self,
        source: &str,
        format: LegalFormat,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (statutes, report) = match self.cache.get(source, format) {
            Some(cached) => cached,
            None => {
                let parts = self.import_lazily(source, format);
                let joined = if parts.is_in_parts() && source.len() > self.chunk_size {
                    lazy::join(parts)
                } else {
                    None
                };
                // An error of a part has the wrong places in its message.
                let result = match joined {
                    Some(result) => result,
                    None => crate::LegalConverter::new().import(source, format)?,
                };
                self.cache
                    .put(source, format, result.0.clone(), result.1.clone());
                result
            }
        };
        self.incremental.detect_changes(source);
        self.incremental.store_results(statutes.clone());
        Ok((statutes, report))
    }

    /// Imports `source` in parts of about the chunk size; each is read when
    /// the iterator gets to it. Without lazy parsing, and for formats whose
    /// records cannot be read apart from each other, there is one part.
    #[must_use]
    pub fn import_lazily<'a>(&self, source: &'a str, format: LegalFormat) -> LazyImport<'a> {
        LazyImport::new(source, format, self.lazy_parsing.then_some(self.chunk_size))
    }

    /// Enables or disables lazy parsing.
    pub fn set_lazy_parsing(&mut self, enabled: bool) {
        self.lazy_parsing = enabled;
    }

    /// Sets the chunk size for lazy parsing, in bytes.
    pub fn set_chunk_size(&mut self, chunk_size: usize) {
        self.chunk_size = chunk_size;
    }

    /// Gets cached conversion or returns None.
    pub fn get_cached(
        &self,
        source: &str,
        format: LegalFormat,
    ) -> Option<(Vec<Statute>, ConversionReport)> {
        self.cache.get(source, format)
    }

    /// Stores conversion result in cache.
    pub fn cache_result(
        &self,
        source: &str,
        format: LegalFormat,
        statutes: Vec<Statute>,
        report: ConversionReport,
    ) {
        self.cache.put(source, format, statutes, report);
    }

    /// Checks if source has changed since last conversion.
    pub fn has_source_changed(&self, source: &str) -> bool {
        self.incremental.has_changed(source)
    }

    /// Updates incremental state with new results.
    pub fn update_incremental_state(&mut self, statutes: Vec<Statute>) {
        self.incremental.store_results(statutes);
    }

    /// Clears all caches.
    pub fn clear_caches(&mut self) {
        self.cache.clear();
    }

    /// Returns cache statistics.
    pub fn cache_stats(&self) -> CacheStats {
        CacheStats {
            entries: self.cache.size(),
            max_entries: self.cache.max_entries,
        }
    }
}

impl Default for HighPerformanceConverter {
    fn default() -> Self {
        Self::new()
    }
}

/// Cache statistics.
#[derive(Debug, Clone)]
pub struct CacheStats {
    /// Number of entries in cache
    pub entries: usize,
    /// Maximum cache entries
    pub max_entries: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    #[test]
    fn test_lazy_parser_chunks() {
        let source = "line1\nline2\nline3\nline4\nline5";
        let mut parser = LazyParser::with_chunk_size(source, 15);

        assert!(parser.chunk_count() > 0);
        assert_eq!(parser.progress(), 0.0);

        let first = parser.next_chunk();
        assert!(first.is_some());
        assert!(parser.progress() > 0.0 && parser.progress() < 1.0);

        while parser.next_chunk().is_some() {}
        assert_eq!(parser.progress(), 1.0);
    }

    #[test]
    fn test_lazy_parser_reset() {
        let source = "line1\nline2\nline3";
        let mut parser = LazyParser::new(source);

        parser.next_chunk();
        parser.next_chunk();
        let progress_before = parser.progress();
        assert!(progress_before > 0.0);

        parser.reset();
        assert_eq!(parser.progress(), 0.0);
    }

    #[test]
    fn test_persistent_cache() {
        let cache = PersistentCache::new(10);

        let statute = Statute::new("test", "Test", Effect::new(EffectType::Grant, "test"));
        let report = ConversionReport::new(LegalFormat::Catala, LegalFormat::L4);

        // Store in cache
        cache.put(
            "source text",
            LegalFormat::Catala,
            vec![statute.clone()],
            report.clone(),
        );

        // Retrieve from cache
        let cached = cache.get("source text", LegalFormat::Catala);
        assert!(cached.is_some());

        let (statutes, cached_report) = cached.unwrap();
        assert_eq!(statutes.len(), 1);
        assert_eq!(statutes[0].id, "test");
        assert_eq!(cached_report.source_format, report.source_format);
    }

    #[test]
    fn test_cache_eviction() {
        let cache = PersistentCache::new(3);

        for i in 0..5 {
            let source = format!("source{}", i);
            let statute = Statute::new(
                format!("test{}", i),
                "Test",
                Effect::new(EffectType::Grant, "test"),
            );
            let report = ConversionReport::new(LegalFormat::Catala, LegalFormat::L4);
            cache.put(&source, LegalFormat::Catala, vec![statute], report);
        }

        // Cache should have at most 3 entries
        assert!(cache.size() <= 3);
    }

    #[test]
    fn test_cache_clear() {
        let cache = PersistentCache::new(10);

        let statute = Statute::new("test", "Test", Effect::new(EffectType::Grant, "test"));
        let report = ConversionReport::new(LegalFormat::Catala, LegalFormat::L4);
        cache.put("source", LegalFormat::Catala, vec![statute], report);

        assert_eq!(cache.size(), 1);
        cache.clear();
        assert_eq!(cache.size(), 0);
    }

    #[test]
    fn test_incremental_converter_changes() {
        let mut converter = IncrementalConverter::new();

        // First conversion - should detect change
        assert!(converter.detect_changes("source v1"));

        // Same source - should not detect change
        assert!(!converter.detect_changes("source v1"));

        // Modified source - should detect change
        assert!(converter.detect_changes("source v2"));
    }

    #[test]
    fn test_incremental_converter_storage() {
        let mut converter = IncrementalConverter::new();

        let statutes = vec![
            Statute::new("test1", "Test 1", Effect::new(EffectType::Grant, "test")),
            Statute::new("test2", "Test 2", Effect::new(EffectType::Grant, "test")),
        ];

        converter.store_results(statutes.clone());
        assert_eq!(converter.previous_results().len(), 2);
        assert_eq!(converter.previous_results()[0].id, "test1");
    }

    #[test]
    fn test_high_performance_converter() {
        let mut converter = HighPerformanceConverter::new();

        // Test lazy parsing setting
        converter.set_lazy_parsing(false);
        converter.set_lazy_parsing(true);

        // Test chunk size setting
        converter.set_chunk_size(32768);

        // Test cache
        let statute = Statute::new("test", "Test", Effect::new(EffectType::Grant, "test"));
        let report = ConversionReport::new(LegalFormat::Catala, LegalFormat::L4);

        converter.cache_result(
            "source",
            LegalFormat::Catala,
            vec![statute.clone()],
            report.clone(),
        );

        let cached = converter.get_cached("source", LegalFormat::Catala);
        assert!(cached.is_some());

        // Test incremental state
        assert!(converter.has_source_changed("new source"));
        converter.update_incremental_state(vec![statute]);

        // Test cache stats
        let stats = converter.cache_stats();
        assert!(stats.entries > 0);
    }

    #[test]
    fn test_cache_stats() {
        let converter = HighPerformanceConverter::with_cache_size(500);
        let stats = converter.cache_stats();

        assert_eq!(stats.entries, 0);
        assert_eq!(stats.max_entries, 500);
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn test_parallel_parser() {
        let parser = ParallelParser::new();
        assert!(parser.num_workers > 0);
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn test_parallel_parse_batch() {
        let parser = ParallelParser::new();
        let sources = vec![
            "source1".to_string(),
            "source2".to_string(),
            "source3".to_string(),
        ];

        let results = parser.parse_batch(sources, |_source| {
            Ok(vec![Statute::new(
                "test",
                "Test",
                Effect::new(EffectType::Grant, "test"),
            )])
        });

        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|r| r.is_ok()));
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn test_parallel_parse_chunked() {
        let parser = ParallelParser::new();
        let source = "line1\nline2\nline3\nline4\nline5\nline6";

        let result = parser.parse_chunked(source, 10, |_chunk| {
            Ok(vec![Statute::new(
                "test",
                "Test",
                Effect::new(EffectType::Grant, "test"),
            )])
        });

        assert!(result.is_ok());
        let statutes = result.unwrap();
        assert!(!statutes.is_empty());
    }

    #[test]
    fn test_lazy_parser_empty_source() {
        let parser = LazyParser::new("");
        assert_eq!(parser.chunk_count(), 0);
        assert_eq!(parser.progress(), 1.0);
    }

    #[test]
    fn test_incremental_has_changed() {
        let converter = IncrementalConverter::new();

        // First check - no previous hash
        assert!(converter.has_changed("source1"));

        // After storing, same source should not have changed
        let mut converter2 = IncrementalConverter::new();
        converter2.detect_changes("source1");
        assert!(!converter2.has_changed("source1"));
        assert!(converter2.has_changed("source2"));
    }
}
